//! `perfy report` (advisor.md §7-§9): goldens from the collector's documents (`common::docs`) and from a console
//! host replaying a week of fixture builds; redaction on by default with fake identifiers (and off with
//! `--no-redact`); Markdown safety of every string that comes from data.
//!
//! Goldens are compared here (the `perfy` crate has no dev-dependency on `perfy-testkit`); `PERFY_BLESS=1`
//! rewrites them, as `perfy_testkit::golden` does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

#[path = "../../perfy-analyze/tests/common/mod.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
mod fixture_common;

use common::{TempDir, docs};
use perfy::cli::redact::Redactor;
use perfy::cli::report::{ReportInput, render};
use perfy::ui::pages::advice::decline::{self, Declines};
use perfy_model::time::Timestamp;
use perfy_wire::advice::{AdviceReply, EventKind, EventLine, Line};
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

fn report(advice: &AdviceReply, redactor: Option<&Redactor>) -> String {
    render(&ReportInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        advice,
        status: None,
        inventory: None,
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor,
        declines: &Declines::new(),
    })
}

/// The documents of `common::docs` with identifiers of every class in an annotation, an evidence value and a run.
fn with_identifiers() -> AdviceReply {
    let mut a = docs::advice();
    a.events.push(EventLine {
        at: Timestamp::from_secs(docs::AT - 600),
        kind: EventKind::Annotation,
        text: Line(
            "note: Jdoe on DESKTOP-ABC123 (jdoe@example.org) changed C:\\Users\\Jdoe\\bios.txt; owner \
             S-1-5-21-1111111111-2222222222-3333333333-1001, NIC 00:11:22:33:44:55, disk \
             {12345678-9abc-def0-1234-56789abcdef0}"
                .to_owned(),
        ),
    });
    // CR-R10-F01: an interface alias is free text, here a person's name and a place.
    a.events.push(EventLine {
        at: Timestamp::from_secs(docs::AT - 300),
        kind: EventKind::Change,
        text: Line("net.0.alias: Ethernet -> Marie Curie VPN".to_owned()),
    });
    a.events.push(EventLine {
        at: Timestamp::from_secs(docs::AT - 200),
        kind: EventKind::Change,
        text: Line("net.1.alias: (absent) -> Bureau de Pierre".to_owned()),
    });
    a.day0[0].evidence.push(perfy_wire::advice::EvidenceLine {
        source: Line("inventory board.serial".to_owned()),
        value: Line("12345678-9ABC-DEF0-1234-56789ABCDEF0".to_owned()),
    });
    a
}

const IDENTIFIERS: [&str; 9] = [
    "Marie Curie",
    "Bureau de Pierre",
    "Jdoe",
    "DESKTOP-ABC123",
    "jdoe@example.org",
    "S-1-5-21-1111111111",
    "00:11:22:33:44:55",
    "12345678-9abc-def0",
    "12345678-9ABC-DEF0",
];

#[test]
fn the_report_of_the_collectors_documents_matches_its_golden() {
    let r = fake_redactor();
    golden("report-documents.md", &report(&docs::advice(), Some(&r)));
}

/// Bug class BC-2858 (LV-08): the report names states and devices as the window does ("Limited", "GPU AMD Radeon
/// RX 9070" from the inventory; it wrote "LIMITED" and "GPU 1002:7550") and lists a source once when two
/// providers share its name (it listed "pdh: ok" twice).
#[test]
fn the_report_names_states_devices_and_sources_as_the_window_does() {
    use perfy_model::identity::SourceName;
    use perfy_model::status::SourceStatus;
    use perfy_wire::ui::{
        InventoryItem, InventoryKey, InventorySnapshot, ServiceState, StatusReply,
    };
    let item = |k: &str, v: &str| InventoryItem {
        key: InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = InventorySnapshot {
        taken_at: Timestamp::from_secs(docs::AT),
        items: vec![
            item("gpu.0.device", "1002:7550"),
            item("gpu.0.name", "AMD Radeon RX 9070"),
        ],
    };
    let entry = |s: &str| perfy_wire::ui::SourceEntry {
        source: SourceName::new(s).expect("source"),
        status: SourceStatus::Ok,
    };
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![entry("pdh"), entry("emi"), entry("pdh")],
    };
    let text = render(&ReportInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        advice: &docs::advice(),
        status: Some(&status),
        inventory: Some(&inventory),
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor: None,
        declines: &Declines::new(),
    });
    // T5-26 (item 387): the page's labels.
    assert!(
        text.contains("- Time by state: Limited 40.6 %, Capped 40.0 %"),
        "{text}"
    );
    assert!(
        text.contains("- Time by limiting part: GPU AMD Radeon RX 9070 30.0 %"),
        "{text}"
    );
    assert!(
        !text.contains("LIMITED") && !text.contains("1002:7550 30"),
        "{text}"
    );
    assert_eq!(text.matches("  - pdh: ok").count(), 1, "{text}");
}

/// Item 623 (A-08): the report rounds its shares as the Advice page does: the states add up to 100 %, Limited is the sum
/// of its limiters (rounded each on its own, the lists read 62.4 and 62.5), a share that rounds to zero reads "under
/// 0.1 %", a share of zero is left out, and a list of zeros has no line.
#[test]
fn the_report_rounds_its_shares_as_the_window_does() {
    let mut advice = docs::advice();
    let game = advice
        .workloads
        .iter_mut()
        .find(|w| w.workload == 2)
        .expect("the Game block");
    let share = |name: &str, share: f32| perfy_wire::advice::Share {
        name: Line(name.to_owned()),
        share,
    };
    game.states = vec![
        share("LIMITED", 0.62464),
        share("CAPPED", 0.18768),
        share("UNCONSTRAINED", 0.18768),
    ];
    game.limiters = vec![
        share("CPU_ALL", 0.6246),
        share("CPU_1T", 0.00004),
        share("MEM", 0.0),
    ];
    let text = report(&advice, None);
    let shares: Vec<&str> = text.lines().filter(|l| l.contains("- Time by")).collect();
    assert_eq!(
        shares[..2],
        [
            "- Time by state: Limited 62.5 %, Capped 18.8 %, Not limited 18.7 %",
            "- Time by limiting part: CPU \\(all cores\\) 62.5 %, CPU \\(single thread\\) under 0.1 %",
        ],
        "{shares:?}"
    );
    let game = advice
        .workloads
        .iter_mut()
        .find(|w| w.workload == 2)
        .expect("the Game block");
    game.states
        .iter_mut()
        .chain(&mut game.limiters)
        .for_each(|s| s.share = 0.0);
    let zeros = report(&advice, None);
    assert!(!zeros.contains("- Time by state:"), "{zeros}");
}

/// The advice report of a status that says no agent runs, for a command in `session` (item 576).
fn report_without_agent(session: perfy::ui::agent_session::AgentSession) -> String {
    use perfy_model::identity::SourceName;
    use perfy_model::status::{ReasonCode, SourceStatus};
    use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![SourceEntry {
            source: SourceName::new("agent").expect("source"),
            status: SourceStatus::Unavailable {
                reason: ReasonCode::NoAgentInSession,
                detail: String::new(),
            },
        }],
    };
    render(&ReportInput {
        agent_session: session,
        advice: &docs::advice(),
        status: Some(&status),
        inventory: None,
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor: None,
        declines: &Declines::new(),
    })
}

/// Item 647 review (BC-3900): right after the service starts, its status has the state Starting and no source; the
/// appendix said "Sources: none reported", as if the service read nothing. It now says that their status is not known
/// yet and to run the report again; a console host's running host started with `--source none` keeps "none
/// reported".
#[test]
fn a_report_of_a_starting_service_says_its_sources_are_not_known_yet() {
    use perfy::cli::report::SOURCES_PENDING;
    use perfy::ui::agent_session::AgentSession;
    use perfy_wire::ui::{ServiceState, StatusReply};
    let line = |state, session| {
        let status = StatusReply {
            state,
            config_error: false,
            no_agent_in_session: false,
            sources: Vec::new(),
        };
        let text = render(&ReportInput {
            agent_session: session,
            advice: &docs::advice(),
            status: Some(&status),
            inventory: None,
            generated: Timestamp::from_secs(docs::AT + 60),
            version: "0.1.0-test",
            redactor: None,
            declines: &Declines::new(),
        });
        // The appendix's line, after the items' own "Sources" lists.
        text.lines()
            .rfind(|l| l.starts_with("- Sources"))
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(
        [
            line(ServiceState::Starting, AgentSession::Console),
            line(ServiceState::Running, AgentSession::Other),
            line(ServiceState::Starting, AgentSession::ConsoleHost),
            line(ServiceState::Running, AgentSession::ConsoleHost),
        ],
        [
            SOURCES_PENDING,
            SOURCES_PENDING,
            SOURCES_PENDING,
            "- Sources: none reported",
        ]
    );
}

/// Item 576: the console session keeps its line, byte for byte.
#[test]
fn the_report_in_the_console_session_keeps_the_no_agent_line() {
    let text = report_without_agent(perfy::ui::agent_session::AgentSession::Console);
    assert!(
        text.contains(&format!("\n- {}\n", perfy::ui::pages::now::NO_AGENT)),
        "{text}"
    );
    assert!(
        text.contains("\n  - agent: unavailable: the Perfy agent is not running in this session\n"),
        "{text}"
    );
    assert!(!text.contains("computer's own screen"), "{text}");
}

/// Item 576 (BC-3513's open instance): the collector counts only the agent of the active console session, so a
/// report made in another session words the line as the window does there, with the window's constant.
#[test]
fn the_report_in_another_session_says_which_agent_counts() {
    let text = report_without_agent(perfy::ui::agent_session::AgentSession::Other);
    assert!(
        text.contains(&format!(
            "\n- {}\n",
            perfy::ui::agent_session::OTHER_NO_AGENT_BANNER
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "\n  - agent: unavailable: {}\n",
            perfy::ui::agent_session::OTHER_NO_AGENT_SHORT
        )),
        "{text}"
    );
    assert!(
        !text.contains("not running in this session")
            && !text.contains("No Perfy agent in this session"),
        "{text}"
    );
}

/// Item 576: a failed query of the command's own session keeps the console line.
#[test]
fn a_failed_session_query_keeps_the_console_line_in_the_report() {
    use perfy::ui::agent_session::AgentSession;
    assert_eq!(
        report_without_agent(AgentSession::of(Err("denied".to_owned()), Some(1))),
        report_without_agent(AgentSession::Console)
    );
}

/// Item 338: the collector gives the agent's one merged GPU status to `adlx`, `adl` and `nvml`; the report's sources
/// say each by its own state and its own part, as the window does, never the merged status on all three lines (a
/// frozen ADLX sample made the NVIDIA line degraded, and an NVIDIA refusal the AMD lines).
#[test]
fn the_report_says_each_gpu_source_by_its_own_state() {
    use perfy_model::identity::SourceName;
    use perfy_model::status::{ReasonCode, SourceStatus};
    use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
    let merged = SourceStatus::Degraded {
        reason: ReasonCode::SignatureInvalid,
        detail: "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values changed for 3 \
                 reads in a row; its values are not sent; nvml: SignatureInvalid: signer"
            .to_owned(),
    };
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: ["adlx", "adl", "nvml"]
            .into_iter()
            .map(|s| SourceEntry {
                source: SourceName::new(s).expect("source"),
                status: merged.clone(),
            })
            .collect(),
    };
    let text = render(&ReportInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        advice: &docs::advice(),
        status: Some(&status),
        inventory: None,
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor: None,
        declines: &Declines::new(),
    });
    for line in [
        "  - adlx: degraded: the driver repeats the same GPU sample \\(the ADLX sample of GPU 0 is frozen: neither \
         its timestamp nor its values changed for 3 reads in a row; its values are not sent\\)\n",
        "  - adl: ok\n",
        "  - nvml: unavailable: the vendor component signature is invalid or unexpected \\(signer\\)\n",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

/// Item 619 review (BC-3787): the report's Sources lines word a console host's broker sources and a failed query of
/// the service manager as the window does, never by the reasons other states share: "disabled in the configuration"
/// for a console host, or "the Perfy broker service is not running" for a service that may run.
#[test]
fn the_report_words_a_broker_not_connected_or_not_queried_as_the_window_does() {
    use perfy_model::identity::SourceName;
    use perfy_model::source_names::{BROKER_NOT_CONNECTED, BROKER_NOT_QUERIED};
    use perfy_model::status::{ReasonCode, SourceStatus};
    use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
    let entry = |source: &str, reason, detail: String| SourceEntry {
        source: SourceName::new(source).expect("source"),
        status: SourceStatus::Unavailable { reason, detail },
    };
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![
            entry(
                "rmsdk",
                ReasonCode::DisabledByConfig,
                BROKER_NOT_CONNECTED.to_owned(),
            ),
            entry(
                "pawnio",
                ReasonCode::BrokerNotRunning,
                format!("{BROKER_NOT_QUERIED}: Win32 error 1722"),
            ),
        ],
    };
    let text = render(&ReportInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        advice: &docs::advice(),
        status: Some(&status),
        inventory: None,
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor: None,
        declines: &Declines::new(),
    });
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("  - rmsdk: ") || l.starts_with("  - pawnio: "))
        .collect();
    assert_eq!(
        lines
            .iter()
            .map(|l| (
                l.contains("This console collector was started without --broker-pipe")
                    || l.contains("could not ask Windows whether Perfy's hardware sensors service is installed"),
                l.contains("disabled in the configuration") || l.contains("is not running"),
            ))
            .collect::<Vec<_>>(),
        vec![(true, false), (true, false)],
        "{lines:#?}"
    );
}

/// Item 302 (BC-2999, CR-R10-F01): Advice names a network limiter by its adapter's kind (`NET Wi-Fi`, `NET wired`),
/// which the report, redacted or not, keeps ("Network Wi-Fi"; the first fix of BC-2999 read "Network"); a code with the GUID
/// digits of the Timeline's codes (`NET {65616a6e...}`) reads "Network". Never the alias, the user's free text, nor
/// the digits.
#[test]
fn a_network_limiter_is_named_without_its_alias_in_the_report() {
    use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};
    let item = |k: &str, v: &str| InventoryItem {
        key: InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = InventorySnapshot {
        taken_at: Timestamp::from_secs(docs::AT),
        items: vec![
            item("net.0.entity", "net/{65616a6e-0000-0000-0000-000000000000}"),
            item("net.0.alias", "Marie Curie VPN"),
        ],
    };
    let r = fake_redactor();
    for (code, shown) in [
        ("NET Wi-Fi", "limiting part: Network Wi-Fi 30.0 %"),
        ("NET wired", "limiting part: Network wired 30.0 %"),
        ("NET {65616a6e...}", "limiting part: Network 30.0 %"),
    ] {
        let mut a = docs::advice();
        a.workloads[0].limiters[0].name = Line(code.to_owned());
        for redactor in [Some(&r), None] {
            let text = render(&ReportInput {
                agent_session: perfy::ui::agent_session::AgentSession::Console,
                advice: &a,
                status: None,
                inventory: Some(&inventory),
                generated: Timestamp::from_secs(docs::AT + 60),
                version: "0.1.0-test",
                redactor,
                declines: &Declines::new(),
            });
            assert!(text.contains(shown), "{code}: {text}");
            assert!(
                !text.contains("Marie Curie") && !text.contains("65616a6e"),
                "{text}"
            );
        }
    }
}

/// DEC-208: an item declined in the window is listed under "Declined" with its date, not under "To act on" nor in
/// the summary's count; a decline whose finding changed (another device) does not hold.
#[test]
fn declined_items_are_listed_under_declined() {
    let a = docs::advice();
    let vram = a.workloads[0].items[0].clone();
    let mut declines = Declines::new();
    decline::decline(&mut declines, &vram, "2026-10-03");
    let text = render(&ReportInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        advice: &a,
        status: None,
        inventory: None,
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor: None,
        declines: &declines,
    });
    assert!(
        text.contains("Summary: 4 items to act on (0 alerts)"),
        "{text}"
    );
    let declined = text.find("## Declined").expect("a Declined group");
    let line = "- GAME.vram VRAM spill (Gaming): declined on 2026-10-03";
    assert!(text.find(line).is_some_and(|at| at > declined), "{text}");
    assert!(!text.contains("### GAME.vram"), "{text}");
    let mut moved = a.clone();
    moved.workloads[0].items[0]
        .evidence
        .push(perfy_wire::advice::EvidenceLine {
            source: Line("inventory gpu.1.name".to_owned()),
            value: Line("Another GPU".to_owned()),
        });
    let text = render(&ReportInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        advice: &moved,
        status: None,
        inventory: None,
        generated: Timestamp::from_secs(docs::AT + 60),
        version: "0.1.0-test",
        redactor: None,
        declines: &declines,
    });
    assert!(!text.contains("## Declined"), "{text}");
    assert!(text.contains("### GAME.vram VRAM spill (Gaming)"), "{text}");
}

/// DEC-210, DEC-203, DEC-207: the report follows the Advice page's groups: the items to act on ranked across the
/// sections (Alert and Advised only), then the early signals, the passing checks and the waiting checks as short
/// lists; a not-applicable check is left out; the cause and the episodes are evidence lines (DEC-206).
#[test]
fn the_report_follows_the_pages_groups() {
    let mut a = docs::advice();
    let mut oem = a.day0[1].clone();
    oem.id = Line("D10".to_owned());
    oem.title = Line("OEM update tool".to_owned());
    oem.state = perfy_wire::advice::ItemState::NotApplicable;
    a.day0.push(oem);
    let text = report(&a, None);
    let at = |s: &str| {
        text.find(s)
            .unwrap_or_else(|| panic!("{s:?} is missing:\n{text}"))
    };
    let order = [
        "## To act on",
        "### D1 BIOS update (Setup)",
        "### D8 PATH folder permissions (Setup)",
        "### X.commit Commit limit nearly reached while RAM was free (Across workloads)",
        "### GAME.vram VRAM spill (Gaming)",
        "### GAME.display Frame rate is capped (Gaming)",
        "## Early signals",
        "### BUILD.cpu All-core CPU-bound builds (Compiling)",
        "## All good",
        "- D3 Smart Access Memory \\(Resizable BAR\\) (Setup): Resizable BAR is on",
        "## Not enough data",
        // T5-06 (item 387): the page's label for what a waiting item lacks.
        "- D2 stability watch Memory profile \\(EXPO\\), stability watch (Setup): The System log is not read yet. \
         Missing inputs: System-log source",
        "## Workloads",
        "## Changes, annotations and runs",
    ];
    for pair in order.windows(2) {
        assert!(at(pair[0]) < at(pair[1]), "{} before {}", pair[0], pair[1]);
    }
    assert!(!text.contains("OEM update tool"), "{text}");
    assert!(
        !text.contains("## For information"),
        "an empty group has no heading"
    );
    assert!(
        text.contains("Summary: 5 items to act on (0 alerts)"),
        "{text}"
    );
    assert!(text.contains("  - cause: "), "{text}");
    assert!(text.contains("  - when: 3 times on 3 days"), "{text}");
}

/// LC-08: "Do first" (T5-15, item 387: the page's label) names the item it follows by its title; an id of no item of
/// the answer stays as received.
#[test]
fn the_after_line_names_items_by_title() {
    let mut advice = docs::advice();
    advice.cross[0].after = vec![Line("D3".to_owned()), Line("D99".to_owned())];
    let text = report(&advice, None);
    assert!(
        text.contains("- Do first: Smart Access Memory \\(Resizable BAR\\), D99\n"),
        "{text}"
    );
}

/// DEC-143: the report has no section for a workload seen for less than 10 minutes without an advice item, keeps one
/// with an item or with more time, and writes no mean confidence in any evidence line (NaN included).
#[test]
fn a_tiny_workload_has_no_section_and_no_evidence_line_shows_a_confidence() {
    let mut a = docs::advice();
    let block = |workload: u8, seconds: u64, with_item: bool| {
        let mut w = a.workloads[1].clone();
        w.workload = workload;
        w.seconds = seconds;
        w.sessions = 1;
        w.confidence = Some(f32::NAN);
        if !with_item {
            w.items.clear();
        }
        w
    };
    let (vm, media, other) = (
        block(5, 20, false),
        block(6, 9 * 60, true),
        block(7, 7200, false),
    );
    a.workloads.extend([vm, media, other]);
    let text = report(&a, None);
    assert!(!text.contains("### VM"), "{text}");
    assert!(!text.contains("1 session, 20 s on"), "{text}");
    assert!(!text.contains("VM ("), "{text}");
    assert!(text.contains("### MEDIA"), "{text}");
    assert!(text.contains("### OTHER"), "{text}");
    assert!(!text.contains("mean confidence"), "{text}");
}

#[test]
fn identifiers_are_redacted_by_default_and_kept_with_no_redact() {
    let r = fake_redactor();
    let redacted = report(&with_identifiers(), Some(&r));
    for id in IDENTIFIERS {
        assert!(!redacted.contains(id), "{id} in the redacted report");
    }
    for mark in [
        "<user-name>",
        "<computer-name>",
        "<email>",
        "<sid>",
        "<mac>",
        "<uuid>",
        "%USERPROFILE%",
        "<interface-alias>",
    ] {
        let escaped = perfy_model::sanitize::markdown(mark, 64);
        assert!(redacted.contains(&escaped), "{mark} placeholder");
    }
    assert!(redacted.contains("- Redaction: on ("));
    // The advice report names the programs it advises on and redaction keeps them: the header says so, so that
    // nobody reads "on" as "safe to publish" (DEC-248).
    assert!(
        redacted.contains("program names are kept, so read the report before you share it"),
        "{redacted}"
    );
    let plain = report(&with_identifiers(), None);
    assert!(plain.contains("- Redaction: off (--no-redact)"));
    assert!(plain.contains("DESKTOP-ABC123"));
    assert!(plain.contains("S-1-5-21-1111111111"));
    assert!(plain.contains("Marie Curie VPN"));
}

#[test]
fn no_link_image_html_or_emphasis_comes_from_the_data() {
    let mut a = docs::advice();
    let payload = "[click](https://evil.example/x) ![img](http://x/i.png) <script>a</script> **b** _c_ `d` \
                   www.example.com x@y.org &#x202e; | # ~\u{202e}";
    a.day0[0].summary = Line(payload.to_owned());
    a.day0[0].title = Line(payload.to_owned());
    a.workloads[0].limiters[0].name = Line(payload.to_owned());
    a.events[0].text = Line(payload.to_owned());
    let text = report(&a, None);
    // Escaped forms such as `\\<script` render as text; the loop below checks that every special is escaped.
    for bad in ["](", "http://", "https://", "www.", "**b**", "\u{202e}"] {
        assert!(!text.contains(bad), "{bad:?} in the report");
    }
    for c in ['[', ']', '<', '>', '!', '`', '*', '_', '&'] {
        for (i, _) in text.match_indices(c) {
            assert!(
                text[..i].ends_with('\\'),
                "unescaped {c:?} at {i}: {}",
                &text[i.saturating_sub(40)..i + 1]
            );
        }
    }
}

// --- End to end: a console host replaying a week of builds -------------------------------------------------

fn collector_exe() -> PathBuf {
    perfy_testkit::built_artifact(
        "perfy-collector.exe",
        "build the workspace first (cargo build -p perfy-collector)",
    )
}

/// 2026-10-04T00:00:00Z.
const T0: i64 = 1_791_072_000;
const DAY: i64 = 86_400;

/// Two F2 builds a day on days 0-4 and 120 s of F14 inference on days 1, 3 and 5, as a trace of the reference
/// machine (`perfy_analyze::synth`), like the collector's replayed-week test.
fn week_trace(path: &Path) {
    use perfy_analyze::synth::{self, Synth};
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::identity::SeriesId;
    use perfy_model::process::{Activity, ProcessSection};
    use perfy_replay::trace::{Origin, TraceGroup, TraceHeader, TraceSeries, TraceWriter};
    let group = GroupId(1);
    let series: Vec<TraceSeries> = synth::reference_series()
        .into_iter()
        .enumerate()
        .map(|(i, desc)| TraceSeries {
            id: SeriesId(u32::try_from(i).expect("ids") + 1),
            group,
            desc,
        })
        .collect();
    let ids: std::collections::HashMap<_, _> =
        series.iter().map(|s| (s.desc.key.clone(), s.id)).collect();
    let header = TraceHeader {
        origin: Origin::Synthetic,
        note: "perfy report test: F2 builds and F14 inference over a week".to_owned(),
        groups: vec![TraceGroup::new(group, 1_000_000).expect("group")],
        series,
    };
    // Each build cut to 295 s of compiling: two a day stay under the 10 min of a recurring day, with the labels of
    // DEC-224 that follow the load from its first second.
    let f2 = fixture_common::traces::f2();
    let idle = f2.first().expect("F2").clone();
    let f2: Vec<perfy_analyze::SecondInput> = f2
        .iter()
        .map(|i| {
            let t = i.t.micros() / 1_000_000;
            let mut out = if (325..330).contains(&t) {
                idle.clone()
            } else {
                i.clone()
            };
            out.t = i.t;
            out
        })
        .collect();
    let f14 = fixture_common::traces::f14();
    let shift = |i: &perfy_analyze::SecondInput, at: i64| {
        let mut i = i.clone();
        i.t = Timestamp::from_micros(i.t.micros() + (T0 + at) * 1_000_000);
        i
    };
    let mut inputs = Vec::new();
    for d in 0..6 {
        if d < 5 {
            for start in [10 * 3600, 12 * 3600] {
                inputs.extend(f2.iter().map(|i| shift(i, d * DAY + start)));
            }
        }
        if d % 2 == 1 {
            let first = f14.first().expect("F14");
            inputs.extend((0..120).map(|t| {
                let mut i = shift(first, d * DAY + 14 * 3600);
                i.t = Timestamp::from_secs(T0 + d * DAY + 14 * 3600 + t);
                i
            }));
        }
    }
    let file = std::fs::File::create(path).expect("trace file");
    let mut w = TraceWriter::new(std::io::BufWriter::new(file), &header).expect("header");
    let mut s = Synth::new();
    for i in &inputs {
        let mut samples: Vec<(SeriesId, Sample)> = s
            .values(i)
            .into_iter()
            .filter_map(|(k, v)| {
                Some((
                    *ids.get(&k)?,
                    Sample {
                        value: v,
                        flags: SampleFlags::NONE,
                    },
                ))
            })
            .collect();
        samples.sort_by_key(|(id, _)| *id);
        let section = synth::process_tick(i).map(|data| ProcessSection {
            group,
            tick: i.t,
            activity: Activity::Unknown,
            data,
        });
        w.write_entry(
            &GroupFrame {
                group,
                tick: i.t,
                samples,
            },
            section.as_ref(),
        )
        .expect("entry");
    }
    w.finish().expect("trace end").flush().expect("flush");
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

/// 358 (BC-3070): the data folder keeps everything (retention choice 7, DEC-193). The replayed week (2026-10-04 to
/// 2026-10-11) is older than the default raw retention, 30 days before today's UTC day, so the serving host's
/// daily job, which runs when it starts, would delete its raw data while the report reads it: the report lost the
/// memory summary and the cool-start runs whenever the job came first (a loaded gate).
fn keep_everything(data: &Path) {
    std::fs::create_dir_all(data).expect("data folder");
    std::fs::write(
        data.join("settings.toml"),
        "settings_version = 1\nretention = 7\nrecording = true\n",
    )
    .expect("settings file");
}

/// The replay runs without a pipe, so the host stops at the end of the trace and stores everything (the open
/// session included); a second console host with no source then serves the stored data on a test pipe.
#[test]
fn os_a_replayed_week_gives_the_report_golden_through_the_pipe() {
    let dir = TempDir::new("report-week");
    let trace = dir.0.join("week.ptrace");
    week_trace(&trace);
    let data = dir.0.join("data");
    keep_everything(&data);
    let replay = Command::new(collector_exe())
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .arg("--source")
        .arg(format!("replay:{}", trace.display()))
        .args(["--replay-speed", "max", "--interval-s", "3600"])
        .stdin(Stdio::null())
        .output()
        .expect("the replay runs");
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let name = perfy_ipc::name::test_name();
    let mut host = Command::new(collector_exe())
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .args(["--pipe", &name, "--source", "none", "--interval-s", "3600"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the collector starts");
    wait_for(&mut host, "listening", Duration::from_secs(30));
    // DEC-208: an empty settings folder of the test's own, so that the report reads no declined items.
    let out = Command::new(env!("CARGO_BIN_EXE_perfy"))
        .env("APPDATA", dir.0.join("appdata"))
        .args([
            "report",
            "--pipe",
            &name,
            "--at",
            "2026-10-11T12:00:00Z",
            "--generated",
            "2026-10-11T12:05:00Z",
        ])
        .output()
        .expect("perfy starts");
    if let Some(stdin) = host.stdin.as_mut() {
        let _ = writeln!(stdin, "q");
    }
    let _ = host.wait();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("UTF-8");
    assert!(text.contains("### BUILD"), "{text}");
    assert!(
        text.contains("- Evidence minimum ≥ 10 builds or ≥ 2 h: met"),
        "{text}"
    );
    assert!(text.contains("### AI.membw"), "{text}");
    assert!(text.contains("- Redaction: on ("));
    // The Perfy version line changes with every release: the golden keeps a placeholder.
    let text: String = text
        .split_inclusive('\n')
        .map(|l| match l.strip_prefix("- Perfy version: ") {
            Some(rest) => format!(
                "- Perfy version: <version>;{}",
                rest.split_once(';').map_or("", |(_, after)| after)
            ),
            None => l.to_owned(),
        })
        .collect();
    golden("report-replayed-week.md", &text);
}

/// The line that the box of a window without OpenGL gives (item 266, `ui::start::REPORT_COMMAND`), run by Windows
/// PowerShell as a user pastes it: the quoted program path runs, `$HOME` names the user's profile folder (here a
/// folder of the test's own) and the report lands there under the name the box gives. Only the program (the binary
/// under test for the installed one) and the pipe differ.
#[test]
fn os_the_start_failure_boxs_line_writes_the_report_from_windows_powershell() {
    let dir = TempDir::new("report-box-line");
    let data = dir.0.join("data");
    keep_everything(&data);
    let name = perfy_ipc::name::test_name();
    let mut host = Command::new(collector_exe())
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .args(["--pipe", &name, "--source", "none", "--interval-s", "3600"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the collector starts");
    wait_for(&mut host, "listening", Duration::from_secs(30));
    let line = format!(
        "{} --pipe {name}",
        perfy::ui::start::REPORT_COMMAND.replace(
            r"C:\Program Files\Perfy\perfy.exe",
            env!("CARGO_BIN_EXE_perfy")
        )
    );
    // `$HOME` follows USERPROFILE. If it did not, the line would write in the real profile: it does not run then.
    let home = dir.0.display().to_string();
    let line = format!("if ($HOME -ne '{home}') {{ throw 'another profile folder' }}; {line}");
    let root = std::env::var("SystemRoot").expect("the Windows folder");
    let out = Command::new(format!(
        r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"
    ))
    .env("APPDATA", dir.0.join("appdata"))
    .env("USERPROFILE", &home)
    .args(["-NoProfile", "-NonInteractive", "-Command", &line])
    .stdin(Stdio::null())
    .output()
    .expect("PowerShell starts");
    if let Some(stdin) = host.stdin.as_mut() {
        let _ = writeln!(stdin, "q");
    }
    let _ = host.wait();
    let written = std::fs::read_to_string(dir.0.join(perfy::ui::start::REPORT_FILE));
    assert!(
        written
            .as_ref()
            .is_ok_and(|report| report.starts_with("# Perfy report\n")),
        "{written:?}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// DEC-248: the agent lists its GPU libraries as ok whether or not their vendor's GPU exists; an advice report of an
/// Intel and NVIDIA computer said `adlx: ok` and `adl: ok`. The appendix's sources now say `not used: no AMD GPU` (or
/// `no NVIDIA GPU`) from the inventory's GPU vendor IDs, as the Hardware support card asks a library only for a GPU of
/// its vendor; a library that fails is not hidden, and without GPUs in the inventory nothing is claimed.
#[test]
fn a_gpu_library_without_a_gpu_of_its_vendor_is_not_used_in_the_report() {
    use perfy_model::identity::SourceName;
    use perfy_model::status::{ReasonCode, SourceStatus};
    use perfy_wire::ui::{
        InventoryItem, InventoryKey, InventorySnapshot, ServiceState, SourceEntry, StatusReply,
    };
    let status = |adlx: SourceStatus| StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: [
            ("adlx", adlx),
            ("adl", SourceStatus::Ok),
            ("nvml", SourceStatus::Ok),
        ]
        .into_iter()
        .map(|(s, status)| SourceEntry {
            source: SourceName::new(s).expect("source"),
            status,
        })
        .collect(),
    };
    let inventory = |devices: &[&str]| InventorySnapshot {
        taken_at: Timestamp::from_secs(docs::AT),
        items: devices
            .iter()
            .enumerate()
            .map(|(i, d)| InventoryItem {
                key: InventoryKey::new(&format!("gpu.{i}.device")).expect("key"),
                value: (*d).to_owned(),
            })
            .collect(),
    };
    let advice = docs::advice();
    let sources = |status: &StatusReply, devices: Option<&[&str]>| {
        let inventory = devices.map(inventory);
        render(&ReportInput {
            agent_session: perfy::ui::agent_session::AgentSession::Console,
            advice: &advice,
            status: Some(status),
            inventory: inventory.as_ref(),
            generated: Timestamp::from_secs(docs::AT + 60),
            version: "0.1.0-test",
            redactor: None,
            declines: &Declines::new(),
        })
    };
    let ok = status(SourceStatus::Ok);
    let intel_nvidia = sources(&ok, Some(&["8086:A780", "10DE:2684"]));
    for line in [
        "  - adlx: not used: no AMD GPU\n",
        "  - adl: not used: no AMD GPU\n",
        "  - nvml: ok\n",
    ] {
        assert!(intel_nvidia.contains(line), "{line}\n{intel_nvidia}");
    }
    let amd = sources(&ok, Some(&["1002:7550"]));
    for line in [
        "  - adlx: ok\n",
        "  - adl: ok\n",
        "  - nvml: not used: no NVIDIA GPU\n",
    ] {
        assert!(amd.contains(line), "{line}\n{amd}");
    }
    // A library that fails keeps its status, and an inventory without GPUs or none claims nothing.
    let refused = status(SourceStatus::Unavailable {
        reason: ReasonCode::SignatureInvalid,
        detail: String::new(),
    });
    let text = sources(&refused, Some(&["8086:A780"]));
    assert!(text.contains("  - adlx: unavailable"), "{text}");
    for devices in [None, Some(&[][..])] {
        let text = sources(&ok, devices);
        assert!(!text.contains("not used"), "{text}");
        assert!(text.contains("  - adlx: ok\n"), "{text}");
    }
}

/// Item 648 (BC-3896): only the collector derives `NoAgentInSession`, so the agent's GPU sources whose status is a
/// merged one with that reason in each vendor's part read as a failed read (`Transient`) in `perfy report`'s
/// sources, in both sessions, and never say that no agent runs (it replaces item 579's wording of such a part for the
/// command's session).
#[test]
fn an_agents_merged_gpu_part_without_an_agent_reads_as_a_failed_read_in_the_report() {
    use perfy::ui::agent_session::{AgentSession, OTHER_NO_AGENT_SHORT};
    use perfy_model::identity::SourceName;
    use perfy_model::status::{ReasonCode, SourceStatus};
    use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: ["adlx", "nvml"]
            .iter()
            .map(|id| SourceEntry {
                source: SourceName::new(id).expect("source"),
                status: SourceStatus::Unavailable {
                    reason: ReasonCode::NoAgentInSession,
                    detail: "adlx: NoAgentInSession; nvml: NoAgentInSession".to_owned(),
                },
            })
            .collect(),
    };
    let report = |session| {
        render(&ReportInput {
            agent_session: session,
            advice: &docs::advice(),
            status: Some(&status),
            inventory: None,
            generated: Timestamp::from_secs(docs::AT + 60),
            version: "0.1.0-test",
            redactor: None,
            declines: &Declines::new(),
        })
    };
    let failed = ReasonCode::Transient.describe();
    for session in [AgentSession::Console, AgentSession::Other] {
        let text = report(session);
        for id in ["adlx", "nvml"] {
            assert!(
                text.contains(&format!("\n  - {id}: unavailable: {failed}\n")),
                "{session:?} {id}: {text}"
            );
        }
        assert!(
            !text.contains("not running in this session") && !text.contains(OTHER_NO_AGENT_SHORT),
            "{session:?}: {text}"
        );
    }
}
