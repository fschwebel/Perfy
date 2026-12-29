//! `perfy report --hardware` (compatibility.md §5, HR-1): the golden of this machine's answers, redaction on by
//! default with fake identifiers (and off with `--no-redact`), the inventory's hardware families, every part that is
//! not read, and the command through a console host's pipe and without a service.
//!
//! Goldens are compared here, as in `tests/report.rs`; `PERFY_BLESS=1` rewrites them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::TempDir;
use perfy::cli::hwreport::{FORMAT_LINE, HardwareInput, TITLE, render};
use perfy::cli::redact::Redactor;
use perfy::ui::local::RuntimeState;
use perfy::ui::support::{NO_INVENTORY, NO_STATUS};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_wire::ui::{
    BuildId, DiagnosticsReply, InventoryItem, InventoryKey, InventorySnapshot, ProviderDiag,
    QuickCheck, ServiceState, SourceEntry, StatusReply,
};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var("PERFY_BLESS").as_deref() == Ok("1") {
        std::fs::create_dir_all(path.parent().expect("folder")).expect("golden folder");
        std::fs::write(&path, actual).expect("golden written");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run with PERFY_BLESS=1)", path.display()))
        .replace("\r\n", "\n");
    assert_eq!(
        expected,
        actual,
        "{} differs (PERFY_BLESS=1 rewrites it)",
        path.display()
    );
}

fn fake_redactor() -> Redactor {
    Redactor::new(
        Some("Jdoe"),
        Some("DESKTOP-ABC123"),
        &[Path::new(r"C:\Users\Jdoe")],
    )
}

/// The sources the installed service lists on this machine (`ui::support` tests), all Ok, and NVML not present.
const SOURCES: [&str; 18] = [
    "pdh-cpu",
    "pdh-mem",
    "emi",
    "nt-proc",
    "pdh",
    "d3dkmt",
    "nvme",
    "ata",
    "volume",
    "iphlp",
    "collector",
    "agent",
    "kraken",
    "adlx",
    "adl",
    "rmsdk",
    "pawnio",
    "presentmon",
];

const GPU: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_05721043&REV_C0\6&2F4A91C&0&00000001";
const NET: &str = "{12345678-9abc-def0-1234-56789abcdef0}";

/// (metric, entity, source) of the catalogue: one or more series per source, two logical processors for the CPU
/// counters.
fn catalogue() -> Vec<SeriesDesc> {
    let cpu0 = EntityKey::cpu_logical(0, 0, 0, 0);
    let cpu1 = EntityKey::cpu_logical(0, 0, 0, 1);
    let pkg = EntityKey::cpu_package(0);
    let gpu = EntityKey::gpu(GPU).expect("gpu key");
    let ssd = EntityKey::disk("WD_BLACK SN850X 4000GB", "0001").expect("disk key");
    let hdd = EntityKey::disk("WDC WD80EAAZ-00BXBB0", "0002").expect("disk key");
    let net = EntityKey::net(NET).expect("net key");
    let chip = EntityKey::chip("nct6687d").expect("chip key");
    let kraken = EntityKey::chip("kraken").expect("chip key");
    let sys = EntityKey::system();
    let mem = EntityKey::memory();
    let list: Vec<(&str, EntityKey, &str)> = vec![
        ("cpu.busy", cpu0.clone(), "pdh-cpu"),
        ("cpu.busy", cpu1, "pdh-cpu"),
        ("mem.used", mem.clone(), "pdh-mem"),
        ("cpu.power.package", pkg.clone(), "emi"),
        ("proc.count", sys.clone(), "nt-proc"),
        ("gpu.util.3d", gpu.clone(), "pdh"),
        ("disk.read.bytes", ssd.clone(), "pdh"),
        ("disk.read.bytes", hdd.clone(), "pdh"),
        ("gpu.vram.dedicated", gpu.clone(), "d3dkmt"),
        ("disk.temp", ssd.clone(), "nvme"),
        ("disk.temp", hdd, "ata"),
        ("disk.free", ssd, "volume"),
        ("net.rx", net, "iphlp"),
        ("self.cpu.time", sys.clone(), "collector"),
        ("agent.cpu.time", sys.clone(), "agent"),
        ("cooler.temp.coolant", kraken, "kraken"),
        ("gpu.temp", gpu.clone(), "adlx"),
        ("gpu.util.memory", gpu, "adl"),
        ("cpu.ppt", pkg.clone(), "rmsdk"),
        ("cpu.tctl", pkg.clone(), "rmsdk"),
        ("cpu.tctl", pkg, "pawnio"),
        ("cpu.temp.ccd", EntityKey::cpu_ccd(0, 0), "pawnio"),
        ("board.temp", chip.clone(), "pawnio"),
        ("board.fan.speed", chip, "pawnio"),
        ("mem.dimm.temp", mem, "pawnio"),
        ("frame.fps", sys, "presentmon"),
        ("cpu.c_state.residency", cpu0, "only-in-catalogue"),
    ];
    list.into_iter()
        .map(|(metric, entity, source)| SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).expect("metric"),
                entity,
                source: SourceName::new(source).expect("source"),
            },
            unit: Unit::Count,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(1.0).expect("resolution"),
            counter_bits: None,
        })
        .collect()
}

fn status() -> StatusReply {
    let mut sources: Vec<SourceEntry> = SOURCES
        .iter()
        .map(|s| SourceEntry {
            source: SourceName::new(s).expect("name"),
            status: SourceStatus::Ok,
        })
        .collect();
    sources.push(SourceEntry {
        source: SourceName::new("nvml").expect("name"),
        status: SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: String::new(),
        },
    });
    // A desktop: the battery source reports no battery, as the service does (LAP-06).
    sources.push(SourceEntry {
        source: SourceName::new("battery").expect("name"),
        status: SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: String::new(),
        },
    });
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources,
    }
}

fn diagnostics() -> DiagnosticsReply {
    DiagnosticsReply {
        proto_version: 6,
        build_id: BuildId::new("0.1.0+test").expect("build"),
        uptime_us: (3 * 3600 + 25 * 60) * 1_000_000,
        last_stage_commit: None,
        db_bytes: 0,
        wal_bytes: 0,
        quick_check: QuickCheck::NotRun,
        providers: SOURCES
            .iter()
            .enumerate()
            .map(|(i, s)| ProviderDiag {
                source: SourceName::new(s).expect("name"),
                status: SourceStatus::Ok,
                samples: 12_000 + i as u64,
                cpu_time_us: 0,
            })
            .collect(),
        process_cpu_time_us: 0,
        working_set_bytes: 0,
        private_bytes: 0,
        stored_samples: 0,
        stored_sample_bytes: 0,
    }
}

/// The reference desktop's facts (`tests/ui_support.rs`) with fake identifiers of every class and facts outside the
/// hardware families.
const FACTS: [(&str, &str); 33] = [
    ("bios.date", "2025-06-03"),
    ("bios.vendor", "American Megatrends International, LLC."),
    ("bios.version", "1.A60"),
    ("bitlocker.c", "on"),
    ("board.manufacturer", "Micro-Star International Co., Ltd."),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ("cpu.family", "0x1A"),
    ("cpu.microcode", "0xB404027"),
    ("cpu.model", "0x44"),
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.vendor", "AuthenticAMD"),
    ("disk.0.model", "WD_BLACK SN850X 4000GB"),
    ("disk.1.model", "WDC WD80EAAZ-00BXBB0"),
    ("disk.count", "2"),
    ("display.0.name", "Monitor of jdoe@example.org"),
    ("gpu.0.device", "1002:7550"),
    ("gpu.0.kind", "discrete"),
    ("gpu.0.name", "AMD Radeon RX 9070"),
    ("gpu.1.device", "1002:13C0"),
    ("gpu.1.kind", "integrated"),
    ("gpu.1.name", "AMD Radeon(TM) Graphics"),
    ("memory.0.type", "DDR5"),
    ("memory.1.type", "DDR5"),
    ("memory.count", "2"),
    ("net.0.alias", "Marie Curie VPN"),
    ("net.0.entity", "net/{12345678-9abc-def0-1234-56789abcdef0}"),
    ("net.1.alias", "Ethernet"),
    ("net.count", "2"),
    ("path.000.dir", r"C:\Users\Jdoe\bin"),
    ("path.001.dir", r"C:\Tools\DESKTOP-ABC123"),
    (
        "wsl.config",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    ),
    ("x3d.driver", "1.0.0.12"),
    ("x3d.driver_state", "running"),
];

fn inventory() -> InventorySnapshot {
    InventorySnapshot {
        taken_at: Timestamp::from_secs(1_793_444_000),
        items: FACTS
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

fn runtimes() -> Vec<(String, RuntimeState)> {
    vec![
        (
            "amdadlx64.dll".to_owned(),
            RuntimeState::Audited("2025.1022.1532.2001".to_owned()),
        ),
        (
            "atiadlxx.dll".to_owned(),
            RuntimeState::Audited("32.0.22029.1019".to_owned()),
        ),
    ]
}

/// 2026-10-31T12:00:00Z.
const GENERATED: i64 = 1_793_448_000;

fn report(redactor: Option<&Redactor>) -> String {
    let (status, diagnostics, series, inventory, runtimes) = (
        status(),
        diagnostics(),
        catalogue(),
        inventory(),
        runtimes(),
    );
    render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Ok(&status),
        diagnostics: Ok(&diagnostics),
        series: Ok(series.iter().collect()),
        inventory: Ok(Some(&inventory)),
        runtimes: Some(&runtimes),
        nvml: Some(&perfy::ui::local::NvmlState::Missing),
        windows: Ok("10.0.26100".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor,
        extras: perfy::cli::hwreport::Extras::none(),
    })
}

/// The fake identifiers of [`FACTS`], none of which may appear in a redacted report.
const IDENTIFIERS: [&str; 7] = [
    "Jdoe",
    "jdoe@example.org",
    "DESKTOP-ABC123",
    "Marie Curie VPN",
    "Ethernet",
    "12345678-9abc-def0-1234-56789abcdef0",
    "sha256:0000",
];

#[test]
fn the_hardware_report_of_this_machine_matches_its_golden() {
    golden("hwreport-documents.md", &report(Some(&fake_redactor())));
}

/// Item 647 (BC-3900): a report made right after the service starts, from a status in the Starting state that lists
/// no source, copied the Components rows that said the hardware sensors service was not installed, and counted "0
/// sources listed, all ok"; the rows and the Sources table now say that the status is not known yet.
#[test]
fn a_report_of_a_starting_service_says_its_status_is_not_known_yet() {
    use perfy::cli::hwreport::STATUS_PENDING;
    let status = StatusReply {
        state: ServiceState::Starting,
        sources: Vec::new(),
        ..status()
    };
    let (diagnostics, series, inventory) = (diagnostics(), catalogue(), inventory());
    let text = render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Ok(&status),
        diagnostics: Ok(&diagnostics),
        series: Ok(series.iter().collect()),
        inventory: Ok(Some(&inventory)),
        runtimes: None,
        nvml: None,
        windows: Ok("10.0.26100".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: Some(&fake_redactor()),
        extras: perfy::cli::hwreport::Extras::none(),
    });
    let said = |s: &str| text.contains(s);
    assert_eq!(
        (
            said(STATUS_PENDING),
            said(NO_STATUS),
            said("| not known yet |"),
            said("hardware sensors service is not installed"),
            said("not in the status"),
        ),
        (true, true, true, false, false),
        "{text}"
    );
}

/// DEC-166 (BC-2750): PawnIO switched off by Perfy's safety check is reported as off, once under BIOS and board, not
/// as missing support of three components; the Sources table says "off" with the broker's detail.
#[test]
fn a_source_switched_off_reads_off_in_the_report() {
    let mut status = status();
    for e in &mut status.sources {
        if e.source.as_str() == "pawnio" {
            e.status = SourceStatus::Unavailable {
                reason: ReasonCode::UnexpectedSideEffect,
                detail:
                    "UnexpectedSideEffect: 1 side effect(s): service P9RdrService_x changed type"
                        .to_owned(),
            };
        }
    }
    let (diagnostics, series, inventory, runtimes) =
        (diagnostics(), catalogue(), inventory(), runtimes());
    let redactor = fake_redactor();
    let text = render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Ok(&status),
        diagnostics: Ok(&diagnostics),
        series: Ok(series.iter().collect()),
        inventory: Ok(Some(&inventory)),
        runtimes: Some(&runtimes),
        nvml: Some(&perfy::ui::local::NvmlState::Missing),
        windows: Ok("10.0.26100".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: Some(&redactor),
        extras: perfy::cli::hwreport::Extras::none(),
    });
    assert!(!text.contains("partial"), "{text}");
    golden("hwreport-pawnio-off.md", &text);
}

/// The report of `status` with this machine's other answers, redacted.
fn report_of(status: &StatusReply) -> String {
    report_in(status, perfy::ui::agent_session::AgentSession::Console)
}

/// [`report_of`] for a command that runs in `session` (item 576): the session is injected, never read.
fn report_in(status: &StatusReply, session: perfy::ui::agent_session::AgentSession) -> String {
    let (diagnostics, series, inventory, runtimes) =
        (diagnostics(), catalogue(), inventory(), runtimes());
    let redactor = fake_redactor();
    render(&HardwareInput {
        agent_session: session,
        status: Ok(status),
        diagnostics: Ok(&diagnostics),
        series: Ok(series.iter().collect()),
        inventory: Ok(Some(&inventory)),
        runtimes: Some(&runtimes),
        nvml: Some(&perfy::ui::local::NvmlState::Missing),
        windows: Ok("10.0.26100".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: Some(&redactor),
        extras: perfy::cli::hwreport::Extras::none(),
    })
}

/// The status of a session without an agent: the agent's sources report `NoAgentInSession`, as the collector does
/// when no agent of the active console session is listed.
fn status_without_agent() -> StatusReply {
    let mut status = status();
    for id in ["agent", "adlx", "adl", "kraken"] {
        set(&mut status, id, unavailable(ReasonCode::NoAgentInSession));
    }
    status.no_agent_in_session = true;
    status
}

/// The Markdown form of a fixed sentence, as the support lines are written.
fn escaped(sentence: &str) -> String {
    perfy_model::sanitize::markdown(sentence, 2048)
}

/// Item 576: the report of a command in the console session keeps its words: the Sources line of `NO_AGENT` and the
/// support lines' "not running in this session".
#[test]
fn the_report_in_the_console_session_keeps_the_no_agent_words() {
    use perfy::ui::agent_session::AgentSession;
    let text = report_in(&status_without_agent(), AgentSession::Console);
    assert!(
        text.contains(&format!("\n- {}\n", perfy::ui::pages::now::NO_AGENT)),
        "{text}"
    );
    assert!(
        text.contains(&escaped("The Perfy agent is not running in this session.")),
        "{text}"
    );
    assert!(
        text.contains("| unavailable: the Perfy agent is not running in this session (code 6) |"),
        "{text}"
    );
    assert!(!text.contains("computer's own screen"), "{text}");
}

/// Item 576 (BC-3513's open instance): the collector counts only the agent of the active console session, so the
/// report of a command in another session words the missing agent as the window does there, in its Sources section
/// and in its support lines, with the window's constants.
#[test]
fn the_report_in_another_session_says_which_agent_counts() {
    use perfy::ui::agent_session::{AgentSession, OTHER_NO_AGENT_BANNER, OTHER_NO_AGENT_SENTENCE};
    let text = report_in(&status_without_agent(), AgentSession::Other);
    assert!(
        text.contains(&format!("\n- {OTHER_NO_AGENT_BANNER}\n")),
        "{text}"
    );
    assert!(text.contains(&escaped(OTHER_NO_AGENT_SENTENCE)), "{text}");
    assert!(
        !text.contains("not running in this session")
            && !text.contains("No Perfy agent in this session"),
        "{text}"
    );
}

/// Item 576: a failed query of the command's own session keeps the console words, as the window does.
#[test]
fn a_failed_session_query_keeps_the_console_words_in_the_report() {
    use perfy::ui::agent_session::AgentSession;
    let status = status_without_agent();
    let unknown = AgentSession::of(Err("denied".to_owned()), Some(1));
    assert_eq!(
        report_in(&status, unknown),
        report_in(&status, AgentSession::Console)
    );
}

/// The report's summary line (its third line).
fn summary_line(text: &str) -> &str {
    text.lines()
        .find(|l| l.starts_with("Summary: "))
        .expect("a summary line")
}

/// Sets the status of `source` in `status`, adding the source when the status does not list it.
fn set(status: &mut StatusReply, source: &str, to: SourceStatus) {
    match status
        .sources
        .iter_mut()
        .find(|e| e.source.as_str() == source)
    {
        Some(e) => e.status = to,
        None => status.sources.push(SourceEntry {
            source: SourceName::new(source).expect("name"),
            status: to,
        }),
    }
}

fn unavailable(reason: ReasonCode) -> SourceStatus {
    SourceStatus::Unavailable {
        reason,
        detail: String::new(),
    }
}

/// DEC-167 (#122): a desktop has no battery; its source is named apart, and the report no longer says "not ok"
/// when nothing else is.
#[test]
fn a_source_without_its_device_is_not_counted_as_not_ok() {
    let mut status = status();
    set(&mut status, "nvml", SourceStatus::Ok);
    let text = report_of(&status);
    assert!(
        summary_line(&text).ends_with(
            "20 sources listed, all ok except 2 with no device on this computer: nvml, battery. With series but not in the status: only-in-catalogue."
        ),
        "{text}"
    );
}

/// Item 622 (BC-3783): a desktop without an ACPI thermal zone reports `pdh-tz` as not present; the report names it
/// with the sources without a device, not as not ok.
#[test]
fn a_desktop_without_a_thermal_zone_has_no_device_for_it() {
    let mut status = status();
    set(&mut status, "nvml", SourceStatus::Ok);
    set(&mut status, "pdh-tz", unavailable(ReasonCode::NotPresent));
    let text = report_of(&status);
    assert!(
        summary_line(&text)
            .contains("all ok except 3 with no device on this computer: nvml, battery, pdh-tz"),
        "{text}"
    );
}

/// DEC-167: the sources without a device are named together after the ones that are not ok.
#[test]
fn sources_without_a_device_follow_the_sources_that_are_not_ok() {
    let mut status = status();
    set(&mut status, "wlan", unavailable(ReasonCode::NotPresent));
    set(
        &mut status,
        "pawnio",
        unavailable(ReasonCode::DriverNotRunning),
    );
    let text = report_of(&status);
    assert!(
        summary_line(&text).ends_with(
            "21 sources listed, 1 not ok: pawnio; 3 with no device on this computer: nvml, battery, wlan. With series but not in the status: only-in-catalogue."
        ),
        "{text}"
    );
}

/// DEC-167 (option B): an AMD desktop's NVIDIA library finds no NVIDIA GPU (`NotPresent`) and the
/// energy meter none either; the report says no "not ok".
#[test]
fn an_amd_desktop_without_an_nvidia_gpu_has_nothing_not_ok() {
    let mut status = status();
    let text = report_of(&status);
    assert!(
        summary_line(&text).ends_with(
            "20 sources listed, all ok except 2 with no device on this computer: nvml, battery. With series but not in the status: only-in-catalogue."
        ),
        "{text}"
    );
    set(&mut status, "emi", unavailable(ReasonCode::NotPresent));
    let text = report_of(&status);
    assert!(
        summary_line(&text).ends_with(
            "20 sources listed, all ok except 3 with no device on this computer: emi, nvml, battery. With series but not in the status: only-in-catalogue."
        ),
        "{text}"
    );
}

/// DEC-167: the NVIDIA library for any other reason (no driver, a refused DLL, degraded) stays not ok.
#[test]
fn the_nvidia_library_for_another_reason_stays_not_ok() {
    for st in [
        unavailable(ReasonCode::VendorRuntimeMissing),
        unavailable(ReasonCode::SignatureInvalid),
        SourceStatus::Degraded {
            reason: ReasonCode::NotPresent,
            detail: String::new(),
        },
    ] {
        let mut status = status();
        set(&mut status, "nvml", st.clone());
        let text = report_of(&status);
        let line = summary_line(&text);
        assert!(
            line.ends_with(
                "20 sources listed, 1 not ok: nvml; 1 with no device on this computer: battery. With series but not in the status: only-in-catalogue."
            ),
            "{st:?}: {line}"
        );
    }
}

/// The Status cell of the row of `id` in the report's Sources table.
fn status_cell<'t>(text: &'t str, id: &str) -> &'t str {
    text.lines()
        .find(|l| l.starts_with(&format!("| {id} |")))
        .unwrap_or_else(|| panic!("a row of {id}: {text}"))
        .split(" | ")
        .nth(2)
        .expect("a status cell")
}

/// The agent's merged GPU status details, as the agent writes them (`perfy_agent::gpus::merge_status`,
/// `perfy_agent::gpu::stamp_status`).
const FROZEN: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values changed \
                      for 3 reads in a row; its values are not sent";
const UNDATED: &str = "adlx: NotSupported: the driver does not advance the ADLX timestamp of GPU 1 while its values \
                       change; its values are sent without that check until the session reopens";

/// `status` with each of the agent's GPU sources listed with `merged`: the collector gives the agent's one merged GPU
/// status to `adlx`, `adl` and `nvml`.
fn with_gpu_status(mut status: StatusReply, merged: &SourceStatus) -> StatusReply {
    for id in ["adlx", "adl", "nvml"] {
        set(&mut status, id, merged.clone());
    }
    status
}

/// Item 338: the Sources table says each of the agent's GPU sources by its own state and its own part of the agent's
/// merged GPU status, with that part's code, as About and Components show them; another vendor's part is left to
/// that vendor's row, and the summary counts each source by its own state. The table said the merged status on all
/// three rows, and the summary counted all three not ok.
#[test]
fn each_gpu_source_reads_its_own_state_and_reason_in_the_sources_table() {
    let refused = SourceStatus::Degraded {
        reason: ReasonCode::SignatureInvalid,
        detail: format!("{FROZEN}; nvml: SignatureInvalid: signer"),
    };
    let text = report_of(&with_gpu_status(status(), &refused));
    assert_eq!(
        status_cell(&text, "adlx"),
        "degraded: the driver repeats the same GPU sample \\(the ADLX sample of GPU 0 is frozen: neither its \
         timestamp nor its values changed for 3 reads in a row; its values are not sent\\) (code 18)"
    );
    assert_eq!(status_cell(&text, "adl"), "ok");
    assert_eq!(
        status_cell(&text, "nvml"),
        "unavailable: the vendor component signature is invalid or unexpected \\(signer\\) (code 9)"
    );
    assert!(
        summary_line(&text).ends_with(
            "20 sources listed, 2 not ok: adlx, nvml; 1 with no device on this computer: battery. With series but not in the status: only-in-catalogue."
        ),
        "{text}"
    );
    // A timestamp the driver does not keep: Ok with its note on adlx, Ok without one on the others.
    let undated = SourceStatus::Degraded {
        reason: ReasonCode::NotSupported,
        detail: UNDATED.to_owned(),
    };
    let text = report_of(&with_gpu_status(status(), &undated));
    assert_eq!(
        status_cell(&text, "adlx"),
        "ok, with a note: the driver gives no sample time \\(the driver does not advance the ADLX timestamp of GPU \
         1 while its values change; its values are sent without that check until the session reopens\\) (code 2)"
    );
    assert_eq!(status_cell(&text, "adl"), "ok");
    assert_eq!(status_cell(&text, "nvml"), "not used: no NVIDIA GPU");
    assert!(
        summary_line(&text).ends_with(
            "20 sources listed, all ok except 2 with no device on this computer: nvml, battery. With series but not in the status: only-in-catalogue."
        ),
        "{text}"
    );
    // A detail of another form (the collector's own) keeps the received status on AMD's rows; NVIDIA's library has
    // no GPU of its vendor on this computer, whatever the agent's state (item 623, R-B-22).
    let odd = SourceStatus::Unavailable {
        reason: ReasonCode::NoAgentInSession,
        detail: "no agent in the console session".to_owned(),
    };
    let text = report_of(&with_gpu_status(status(), &odd));
    assert_eq!(status_cell(&text, "nvml"), "not used: no NVIDIA GPU");
    for id in ["adlx", "adl"] {
        assert_eq!(
            status_cell(&text, id),
            "unavailable: the Perfy agent is not running in this session \\(no agent in the console session\\) \
             (code 6)",
            "{id}"
        );
    }
}

/// DEC-167: a real failure of a device source stays not ok: Degraded or Unavailable for another reason, and a
/// source that is not a device source (PawnIO not installed reports `NotPresent` too).
#[test]
fn a_failing_device_source_stays_not_ok() {
    let mut status = status();
    set(&mut status, "nvml", SourceStatus::Ok);
    set(
        &mut status,
        "battery",
        SourceStatus::Degraded {
            reason: ReasonCode::NotPresent,
            detail: "one battery of two answers".to_owned(),
        },
    );
    set(
        &mut status,
        "wlan",
        unavailable(ReasonCode::DriverNotRunning),
    );
    set(&mut status, "pawnio", unavailable(ReasonCode::NotPresent));
    let text = report_of(&status);
    let line = summary_line(&text);
    assert!(
        line.ends_with("21 sources listed, 3 not ok: pawnio, battery, wlan; 1 with no device on this computer: nvml. With series but not in the status: only-in-catalogue."),
        "{line}"
    );
}

#[test]
fn identifiers_are_redacted_by_default_and_kept_with_no_redact() {
    let text = report(Some(&fake_redactor()));
    assert!(text.starts_with(TITLE), "{text}");
    assert!(text.contains(FORMAT_LINE), "{text}");
    assert!(text.contains("- Redaction: on ("), "{text}");
    for id in IDENTIFIERS {
        assert!(!text.contains(id), "{id} in the report:\n{text}");
    }
    assert!(text.contains(r"\<interface-alias\>"), "{text}");
    assert!(text.contains(r"\<email\>"), "{text}");
    let plain = report(None);
    assert!(
        plain.contains("- Redaction: off (--no-redact): the report may contain identifiers"),
        "{plain}"
    );
    assert!(plain.contains("Marie Curie VPN"), "{plain}");
    assert!(
        plain.contains("jdoe@example.org")
            || plain.contains("jdoe\\[@\\]example.org")
            || plain.contains("jdoe[@]example.org"),
        "{plain}"
    );
}

#[test]
fn the_inventory_lists_hardware_families_and_counts_the_others() {
    let text = report(Some(&fake_redactor()));
    let inventory = text
        .split("## Inventory")
        .nth(1)
        .expect("inventory section");
    for family in ["path.", "wsl.", "bitlocker.", "net.0.entity"] {
        assert!(!inventory.contains(family), "{family} listed:\n{inventory}");
    }
    assert!(
        inventory.contains("Left out, not hardware: bitlocker (1), path (2), wsl (1)."),
        "{inventory}"
    );
    assert!(
        inventory.contains("Left out, the network adapters' interface identifiers: 1."),
        "{inventory}"
    );
    for heading in ["### bios", "### cpu", "### gpu", "### net", "### x3d"] {
        assert!(inventory.contains(heading), "{heading}:\n{inventory}");
    }
    assert!(inventory.contains(r"- net.count: 2"), "{inventory}");
}

#[test]
fn every_part_that_is_not_read_says_so() {
    let text = render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Err("the service did not answer".to_owned()),
        diagnostics: Err("the service did not answer".to_owned()),
        series: Err("the service did not answer".to_owned()),
        inventory: Err("the service did not answer".to_owned()),
        runtimes: None,
        nvml: None,
        windows: Err("RtlGetVersion failed".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: Some(&fake_redactor()),
        extras: perfy::cli::hwreport::Extras::none(),
    });
    for heading in [
        "## Hardware support",
        "## Sources",
        "## Vendor runtimes and drivers",
        "## Inventory",
    ] {
        assert!(text.contains(heading), "{heading}:\n{text}");
    }
    for sentence in [
        "Not assessed: the service's status was not read: the service did not answer.",
        "- Status: not read: the service did not answer",
        "- Reads: not read: the service did not answer",
        "- Metrics: not read: the service did not answer",
        "No source reported.",
        "- AMD runtimes: not checked",
        "- Windows: not read: RtlGetVersion failed",
        "Not read: the service did not answer.",
        "service details not read: the service did not answer",
        "inventory not read",
    ] {
        assert!(text.contains(sentence), "{sentence}:\n{text}");
    }
    assert!(text.contains(NO_STATUS), "{text}");
    let empty = render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Ok(&status()),
        diagnostics: Ok(&diagnostics()),
        series: Ok(Vec::new()),
        inventory: Ok(None),
        runtimes: Some(&[]),
        nvml: None,
        windows: Ok("10.0.26100".to_owned()),
        connected: false,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: None,
        extras: perfy::cli::hwreport::Extras::none(),
    });
    for sentence in [
        "No inventory snapshot yet.",
        "no inventory snapshot yet",
        "- AMD runtimes: not checked, the System32 folder was not found",
        perfy::ui::pages::support::DISCONNECTED,
        NO_INVENTORY,
    ] {
        assert!(empty.contains(sentence), "{sentence}:\n{empty}");
    }
}

/// Bug class BC-2855 (LV-13): not connected and no status ever read, the report does not say its states come from
/// the last status the service sent; it says none was received. With a status held, it keeps the first sentence.
#[test]
fn without_any_status_the_report_does_not_claim_a_last_one() {
    use perfy::ui::pages::support::{DISCONNECTED, DISCONNECTED_NO_STATUS};
    let text = render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Err("the service did not answer".to_owned()),
        diagnostics: Err("the service did not answer".to_owned()),
        series: Err("the service did not answer".to_owned()),
        inventory: Err("the service did not answer".to_owned()),
        runtimes: None,
        nvml: None,
        windows: Ok("10.0.26100".to_owned()),
        connected: false,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: None,
        extras: perfy::cli::hwreport::Extras::none(),
    });
    assert!(text.contains(DISCONNECTED_NO_STATUS), "{text}");
    assert!(!text.contains(DISCONNECTED), "{text}");
}

/// The catalogue alone not read: the rows are not assessed, rather than every source read as delivering nothing.
#[test]
fn without_the_series_list_no_component_is_called_partial() {
    let (status, diagnostics, inventory) = (status(), diagnostics(), inventory());
    let text = render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Ok(&status),
        diagnostics: Ok(&diagnostics),
        series: Err("the request timed out".to_owned()),
        inventory: Ok(Some(&inventory)),
        runtimes: None,
        nvml: None,
        windows: Ok("10.0.26100".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: None,
        extras: perfy::cli::hwreport::Extras::none(),
    });
    assert!(
        text.contains(
            "Not assessed: the service's series list was not read: the request timed out."
        ),
        "{text}"
    );
    assert!(!text.contains(": Partial"), "{text}");
    assert!(!text.contains("delivers no reading"), "{text}");
}

// --- End to end: a console host's pipe and no service ------------------------------------------------------

fn collector_exe() -> PathBuf {
    perfy_testkit::built_artifact(
        "perfy-collector.exe",
        "build the workspace first (cargo build -p perfy-collector)",
    )
}

/// Waits for a stdout line of `child` containing `text`.
fn wait_for(child: &mut std::process::Child, text: &str, limit: Duration) {
    let stdout = child.stdout.take().expect("stdout");
    let (send, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    let deadline = Instant::now() + limit;
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(l) if l.contains(text) => return,
            Ok(_) => {}
            Err(_) => {
                let _ = child.kill();
                panic!("no line with {text:?}");
            }
        }
    }
}

/// A console host serving `data` on the test pipe `name`, stopped when dropped (also when a test fails).
struct Host(std::process::Child);

impl Host {
    fn start(data: &Path, name: &str) -> Host {
        let child = Command::new(collector_exe())
            .arg("--console")
            .arg("--data-dir")
            .arg(data)
            .args(["--pipe", name, "--source", "none", "--interval-s", "3600"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the collector starts");
        let mut host = Host(child);
        wait_for(&mut host.0, "listening", Duration::from_secs(30));
        host
    }

    fn stop(&mut self) {
        if let Some(stdin) = self.0.stdin.as_mut() {
            let _ = writeln!(stdin, "q");
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A first host creates the database and stops; the snapshot is recorded while no host holds it; a second host
/// serves it.
#[test]
fn os_the_hardware_report_comes_through_the_pipe() {
    let dir = TempDir::new("hwreport-pipe");
    let data = dir.0.join("data");
    let name = perfy_ipc::name::test_name();
    Host::start(&data, &name).stop();
    {
        use perfy_store::db::{Access, open};
        let mut conn = open(&data.join("perfy.db"), Access::ReadWrite).expect("open");
        let items: Vec<perfy_model::inventory::Item> = [
            ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("net.0.alias", "Marie Curie VPN"),
            ("net.0.entity", "net/{12345678-9abc-def0-1234-56789abcdef0}"),
            ("net.count", "1"),
            ("path.000.dir", r"C:\Users\Jdoe\bin"),
        ]
        .iter()
        .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
        .collect();
        let snapshot =
            perfy_model::inventory::Snapshot::new(Timestamp::from_secs(GENERATED - 60), items)
                .expect("snapshot");
        perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
    }
    let mut host = Host::start(&data, &name);
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_perfy"))
            .args([
                "report",
                "--hardware",
                "--pipe",
                &name,
                "--generated",
                "2026-10-31T12:00:00Z",
            ])
            .args(extra)
            .output()
            .expect("perfy starts")
    };
    // Item 647 review (BC-3900): the console host, started with `--source none`, lists no source once it runs; the
    // report on its pipe reads that as known, as the window on that pipe does, within a few seconds of the host's
    // start (the delay that `STATUS_PENDING` gives). It took the console words and stayed "not known yet" for good.
    let deadline = Instant::now() + Duration::from_secs(10);
    let published = loop {
        let text = String::from_utf8_lossy(&run(&[]).stdout).into_owned();
        if !text.contains(perfy::cli::hwreport::STATUS_PENDING) || Instant::now() >= deadline {
            break text;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let out = run(&[]);
    let file = dir.0.join("r.md");
    let file_arg = file.to_str().expect("UTF-8 path");
    let written = run(&["--out", file_arg]);
    let again = run(&["--out", file_arg]);
    host.stop();
    assert!(
        !published.contains(perfy::cli::hwreport::STATUS_PENDING),
        "{published}"
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("UTF-8");
    assert!(text.starts_with(TITLE), "{text}");
    assert!(text.contains("- Redaction: on ("), "{text}");
    assert!(
        text.contains("- cpu.name: AMD Ryzen 9 9950X3D 16-Core Processor"),
        "{text}"
    );
    assert!(
        text.contains(r"- net.0.alias: \<interface-alias\>"),
        "{text}"
    );
    for id in ["Marie Curie VPN", "12345678-9abc", "Jdoe"] {
        assert!(!text.contains(id), "{id} in the report:\n{text}");
    }
    assert!(
        written.status.success(),
        "{}",
        String::from_utf8_lossy(&written.stderr)
    );
    let saved = std::fs::read_to_string(&file).expect("the report file");
    assert!(saved.starts_with(TITLE), "{saved}");
    // Item 439: after the "written to" line, one line with the address of the issue form; none on standard output
    // (the report alone), and none when nothing was written.
    let form_line = format!(
        "perfy report: to report a hardware problem, paste the report in the \"Hardware support\" form at {}",
        perfy_win::helper::HARDWARE_SUPPORT_FORM
    );
    let err = String::from_utf8_lossy(&written.stderr);
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 2, "{err}");
    assert!(lines[0].starts_with("perfy report: written to "), "{err}");
    assert_eq!(lines[1], form_line);
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!text.contains("github.com"), "{text}");
    assert!(!String::from_utf8_lossy(&again.stderr).contains("github.com"));
    assert_eq!(again.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("cannot write"),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
}

#[test]
fn os_without_a_service_the_hardware_report_is_written_and_says_so() {
    // Item 451 (review 447, A-04): the report is written with every heading, each part that needs the service
    // saying it is not reachable (compatibility.md section 5); it exited 1 with one sentence and no report.
    let out = Command::new(env!("CARGO_BIN_EXE_perfy"))
        .args([
            "report",
            "--hardware",
            "--pipe",
            &perfy_ipc::name::test_name(),
        ])
        .output()
        .expect("perfy starts");
    assert_eq!(out.status.code(), Some(0));
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(err.trim_end().lines().count(), 1, "{err}");
    assert!(
        err.starts_with("perfy report: the service is not reachable"),
        "{err}"
    );
    assert!(!err.contains("panicked"), "{err}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with(perfy::cli::hwreport::TITLE), "{text}");
    assert!(
        text.contains("- Not connected: no status received from the service yet."),
        "{text}"
    );
    for heading in [
        "## Hardware support",
        "## Sources",
        "## Readings",
        "## Vendor runtimes and drivers",
        "## Inventory",
    ] {
        assert!(text.contains(heading), "{heading}: {text}");
    }
    assert!(text.contains("the service is not reachable"), "{text}");
}

/// The merged GPU status of an agent build whose vendors both report a missing agent, on each of the agent's GPU
/// sources, as the collector hands the agent's one status to all three.
fn status_with_merged_no_agent_parts() -> StatusReply {
    let mut status = status();
    for id in ["adlx", "adl", "nvml"] {
        set(
            &mut status,
            id,
            SourceStatus::Unavailable {
                reason: ReasonCode::NoAgentInSession,
                detail: "adlx: NoAgentInSession; nvml: NoAgentInSession".to_owned(),
            },
        );
    }
    status
}

/// Item 648 (BC-3896): only the collector derives `NoAgentInSession`, so a part of the agent's merged GPU status with
/// that reason reads as a failed read (`Transient`) in the Sources table, in both sessions, and never says that no
/// agent runs (it replaces item 579's wording of such a part for the command's session).
#[test]
fn an_agents_merged_gpu_part_without_an_agent_reads_as_a_failed_read_in_the_report() {
    use perfy::ui::agent_session::{AgentSession, OTHER_NO_AGENT_SHORT};
    let failed = escaped(ReasonCode::Transient.describe());
    for session in [AgentSession::Console, AgentSession::Other] {
        let text = report_in(&status_with_merged_no_agent_parts(), session);
        assert!(
            text.contains(&format!("| unavailable: {failed} (code 22) |")),
            "{session:?}: {text}"
        );
        assert!(
            !text.contains(&format!(
                "| unavailable: {} (code 6) |",
                escaped(OTHER_NO_AGENT_SHORT)
            )) && !text.contains("| unavailable: the Perfy agent is not running in this session"),
            "{session:?}: {text}"
        );
    }
}
