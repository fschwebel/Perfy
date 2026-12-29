//! Display names of the collector's sources and what each feeds ("AMD GPU (ADLX) · adlx": "GPU temperatures, clocks,
//! fan, VRAM"), and one sentence per reason code, for About's Sources table and Components (UIR-17) and the reasons on Now.
//! The names and what each source feeds are the one table of `perfy_model::source_names`, re-exported here, which
//! Explain's missing-source lines name too (item 546); the sentences are the window's own.
//!
//! Owner: Phase 1 track N2 (docs/design/ui-review-2026-10-06.md §6).

use crate::ui::agent_session::AgentSession;
pub use perfy_model::source_names::{
    EVENT_SOURCES, HOST_PARTS, SOURCES, SourceName, display_name, lookup,
};
use perfy_model::status::{ReasonCode, SourceStatus};

/// The part of the Ryzen Master SDK's list in the catalogue ([`SOURCES`]) that another source also reads: the CPU's
/// Tctl, which PawnIO reads from the CPU's registers.
const RMSDK_TCTL: &str = "Tctl, ";

/// What the Ryzen Master SDK reads, in the one list of the catalogue (About's Sources table) for Now's CPU card and
/// Components (item 623, A-17 and R-B-21: Now said "Tctl, PPT, TDC, EDC and voltages" and Components "PPT, TDC, EDC,
/// the HTC limit and core voltages"). With `tctl_elsewhere` (another source reads the CPU's Tctl), the list leaves
/// Tctl out, which is not lost then.
pub fn rmsdk_reads(tctl_elsewhere: bool) -> &'static str {
    let all = lookup("rmsdk").feeds;
    if tctl_elsewhere {
        all.strip_prefix(RMSDK_TCTL).unwrap_or(all)
    } else {
        all
    }
}

/// Whether the agent of the console session provides the source.
pub fn needs_agent(id: &str) -> bool {
    matches!(id, "adlx" | "adl" | "nvml" | "kraken" | "agent")
}

/// The broker's sources: once the service has published the status of its sources, it leaves them out only when
/// the service manager says that the Perfy broker service (the hardware sensors service of the setup) is not
/// installed (`perfy-collector` `broker_client::service_providers`, SIDE-01; a failed query lists them, item 619); a
/// console host lists them always with the native source, without `--broker-pipe` as not connected
/// ([`BrokerLink`]); a console host of another source lists no hardware source
/// ([`Unlisted::NotReadByConsoleHost`]). Before that first status, the service's status lists no source
/// ([`status_pending`], item 647): the missing entries then say nothing about the broker.
pub const BROKER_SOURCES: [&str; 2] = ["rmsdk", "pawnio"];

/// Whether a status in the service state `state` that lists `listed` sources was sent before the service published
/// the status of its sources, for a window in `session` (item 647, BC-3900): the collector's pipe answers from the
/// moment it is open with the state Starting and no source (`perfy-collector` `ipc::IpcServer::start_readers`),
/// and its runtime publishes its sources' statuses with the state Running a moment later (`host.rs`). Such a status
/// says nothing about any source, so the window says that the status is not known yet instead of reading each
/// missing entry as a source not installed or not reported. A service always lists its native sources once it has
/// published, so a status that lists none is also not known yet, in any state; a console host started with
/// `--source none` lists none for good once it has published (the state Running), and its window says so by source
/// ([`Unlisted::NotReadByConsoleHost`]). A status that lists sources is read entry by entry in every state, as Now,
/// About and the reports' tables read it: only the empty list of the placeholder is pending.
pub fn status_pending(
    state: perfy_wire::ui::ServiceState,
    listed: usize,
    session: AgentSession,
) -> bool {
    listed == 0
        && (state == perfy_wire::ui::ServiceState::Starting || session != AgentSession::ConsoleHost)
}

/// Why the service's status has no entry for a source the window knows (T4-UI): the cause is said from what is
/// known, not from the missing entry alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlisted {
    /// A source of the agent ([`needs_agent`]) while the status says no agent runs in the session.
    NoAgent,
    /// A broker source ([`BROKER_SOURCES`]) in a status that lists the service's sources ([`status_pending`] is
    /// false): the service manager said that Perfy's hardware sensors service is not installed.
    BrokerNotInstalled,
    /// A broker source on a console host's window (`AgentSession::ConsoleHost`, item 619): a console host of this
    /// build lists both with the native source, so a missing entry means one started with another source
    /// (synthetic, none, replay), which reads no hardware ([`CONSOLE_NOT_NATIVE`]). Listing them there would add a
    /// provider to a replay's runtime and a sample group to its store.
    NotReadByConsoleHost,
    /// Any other source: this service does not report it (an older build than the window).
    NotInThisService,
}

/// Why the status lists no entry for `id`, with `no_agent_in_session` from the same status, for a window in
/// `session` (a console host's window: `AgentSession::ConsoleHost`). Asked only of a status that lists the
/// service's sources: a status sent before ([`status_pending`]) is not known yet, for every source.
pub fn unlisted(
    id: &str,
    no_agent_in_session: bool,
    session: crate::ui::agent_session::AgentSession,
) -> Unlisted {
    if needs_agent(id) && no_agent_in_session {
        Unlisted::NoAgent
    } else if BROKER_SOURCES.contains(&id)
        && session == crate::ui::agent_session::AgentSession::ConsoleHost
    {
        Unlisted::NotReadByConsoleHost
    } else if BROKER_SOURCES.contains(&id) {
        Unlisted::BrokerNotInstalled
    } else {
        Unlisted::NotInThisService
    }
}

/// What the status of a broker source ([`BROKER_SOURCES`]) says beyond its reason, read from its detail (item 619):
/// the service reports the same reasons for other states (`DisabledByConfig` when `config.toml` turns the source
/// off, `BrokerNotRunning` when the connection to the hardware sensors service fails).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrokerLink {
    /// A console host started without `--broker-pipe` (`perfy_model::source_names::BROKER_NOT_CONNECTED`).
    NotConnected,
    /// The service's query of the service manager failed when the service started
    /// (`perfy_model::source_names::BROKER_NOT_QUERIED`).
    NotQueried,
}

/// The sentence of a broker source on a console host started without `--broker-pipe` (item 619): the console host
/// connects only to a console host of the hardware sensors service (`perfy-broker --console --pipe <name>`; it
/// refuses the installed service's pipe names), and its connection thread connects again with a backoff until that
/// host answers.
pub const CONSOLE_WITHOUT_BROKER: &str = "This console collector was started without --broker-pipe, so it does not \
                                          read Perfy's hardware sensors service. To read it, start the service's \
                                          console host with perfy-broker --console --pipe <name>, then start this \
                                          collector again with --broker-pipe <name>; it will then connect to it.";

/// [`CONSOLE_WITHOUT_BROKER`] after "<source>: " on Now's cards.
pub const CONSOLE_WITHOUT_BROKER_SHORT: &str =
    "not read by this console collector (started without --broker-pipe)";

/// The sentence of a broker source that a console host's status does not list ([`Unlisted::NotReadByConsoleHost`],
/// item 619): a console host started with a `--source` other than native (synthetic, none, replay) runs no hardware
/// provider and connects to no hardware sensors service, with or without `--broker-pipe`.
pub const CONSOLE_NOT_NATIVE: &str = "This console collector was started with a --source other than native, so it \
                                      reads no hardware, and not Perfy's hardware sensors service. To read it, start \
                                      the service's console host with perfy-broker --console --pipe <name>, then \
                                      start this collector again with --source native --broker-pipe <name>; it will \
                                      then connect to it.";

/// [`CONSOLE_NOT_NATIVE`] after "<source>: " on Now's cards.
pub const CONSOLE_NOT_NATIVE_SHORT: &str =
    "not read by this console collector (started with a --source other than native)";

/// The sentence of a broker source whose service could not query the service manager (item 619): the service asks
/// once, when it starts (`perfy-collector` `broker_client::service_providers`), so a restart of Windows asks again.
pub const BROKER_NOT_QUERIED: &str = "When Perfy's service started, it could not ask Windows whether Perfy's \
                                      hardware sensors service is installed, so it does not read this. Restart \
                                      Windows: Perfy's service will ask again when it starts.";

/// [`BROKER_NOT_QUERIED`] after "<source>: " on Now's cards.
pub const BROKER_NOT_QUERIED_SHORT: &str =
    "Perfy could not check its hardware sensors service: restart Windows";

impl BrokerLink {
    /// The sentence of the state, for About's Sources table and Components.
    pub fn sentence(self) -> &'static str {
        match self {
            BrokerLink::NotConnected => CONSOLE_WITHOUT_BROKER,
            BrokerLink::NotQueried => BROKER_NOT_QUERIED,
        }
    }

    /// The sentence of the state with the status detail `detail` when it adds something: Windows' error of a failed
    /// query; a console host's detail repeats its sentence (as item 623 found for PresentMon, R-B-23).
    pub fn sentence_with(self, detail: &str) -> String {
        match self {
            BrokerLink::NotConnected => self.sentence().to_owned(),
            BrokerLink::NotQueried => with_detail(self.sentence(), detail),
        }
    }

    /// The Status cell of the state in the hardware and stored reports, without its code: "off: <sentence>" for a
    /// console host, whose source is off as PresentMon without `--frame-target` is (`tone::standing`), and
    /// "unavailable: <sentence> (<detail>)" for a failed query, whose detail carries Windows' error.
    pub fn report_text(self, detail: &str) -> String {
        match self {
            BrokerLink::NotConnected => format!("off: {}", self.sentence()),
            BrokerLink::NotQueried if detail.is_empty() => {
                format!("unavailable: {}", self.sentence())
            }
            BrokerLink::NotQueried => format!("unavailable: {} ({detail})", self.sentence()),
        }
    }

    /// The short phrase of the state, for Now's cards.
    pub fn short(self) -> &'static str {
        match self {
            BrokerLink::NotConnected => CONSOLE_WITHOUT_BROKER_SHORT,
            BrokerLink::NotQueried => BROKER_NOT_QUERIED_SHORT,
        }
    }
}

/// What the status `status` of the source `id` says beyond its reason ([`BrokerLink`]); `None` for any other source
/// or state.
pub fn broker_link(id: &str, status: &SourceStatus) -> Option<BrokerLink> {
    use perfy_model::source_names::{BROKER_NOT_CONNECTED, BROKER_NOT_QUERIED};
    if !BROKER_SOURCES.contains(&id) {
        return None;
    }
    match status {
        SourceStatus::Unavailable {
            reason: ReasonCode::DisabledByConfig,
            detail,
        } if detail == BROKER_NOT_CONNECTED => Some(BrokerLink::NotConnected),
        SourceStatus::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail,
        } if detail.starts_with(BROKER_NOT_QUERIED) => Some(BrokerLink::NotQueried),
        _ => None,
    }
}

/// The service's settings file (architecture.md §4, install.md): the installer writes it with every `[vendors]`
/// switch on `auto`; only administrators can change it.
pub const CONFIG_FILE: &str = r"C:\ProgramData\Perfy\config.toml";

/// How to repair Perfy's own files (install.md §6): Repair restores the files the setup installed.
pub const REPAIR_PERFY: &str = "repair Perfy: in Settings > Apps > Installed apps, open the menu beside Perfy, \
                                choose Modify, then Repair";

/// The software a vendor source loads, as the reason sentences name it (item 496, W-07: "the vendor component" named
/// none): the AMD and NVIDIA sources load their graphics driver's library, PresentMon is installed by Perfy's setup;
/// "this component" without a source, else the source's display name.
fn component(id: &str) -> String {
    match id {
        "pawnio" => "PawnIO".to_owned(),
        // Item 623 (A-17, R-B-21): the display name of About's Sources table and Explain, not the product name.
        "rmsdk" => "the Ryzen Master SDK".to_owned(),
        "adlx" | "adl" => "the AMD graphics driver".to_owned(),
        "nvml" => "the NVIDIA graphics driver".to_owned(),
        "presentmon" => "PresentMon".to_owned(),
        "" => "this component".to_owned(),
        other => display_name(other),
    }
}

/// Perfy's reading of the source `id` inside a sentence, for what the reading did ("Perfy's reading of the network
/// adapters stopped responding"): the state of a source is that of Perfy's own reading, so that no text says that the
/// device, its driver or the part of Windows it goes through failed (review of item 623).
pub(crate) fn reading(id: &str) -> &'static str {
    match id {
        "pdh-cpu" => "Perfy's reading of the CPU's load and clocks",
        "nt-proc" => "Perfy's reading of the processes",
        "emi" => "Perfy's reading of the CPU's power",
        "rmsdk" => "Perfy's reading through the Ryzen Master SDK",
        "pawnio" => "Perfy's reading through PawnIO",
        "pdh" => "Perfy's reading of Windows' GPU and disk counters",
        "adlx" | "adl" => "Perfy's reading through the AMD graphics driver",
        "nvml" => "Perfy's reading through the NVIDIA graphics driver",
        "d3dkmt" => "Perfy's reading of the GPU's temperature",
        "pdh-mem" => "Perfy's reading of the memory use",
        "pdh-tz" => "Perfy's reading of the ACPI thermal zones",
        "kraken" => "Perfy's reading of the AIO cooler",
        "nvme" => "Perfy's reading of the NVMe drives' health",
        "ata" => "Perfy's reading of the SATA drives' health",
        "iphlp" => "Perfy's reading of the network adapters",
        "wlan" => "Perfy's reading of the Wi-Fi signal",
        "battery" => "Perfy's reading of the battery",
        "presentmon" => "Perfy's reading of the frame times",
        _ => "Perfy's reading",
    }
}

/// `text` with its first letter upper case.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// How to open the service's settings file: Notepad's Open box lists text files only, so the path is pasted as the
/// file name (item 499).
fn open_config() -> String {
    format!(
        "open Notepad as administrator, choose File > Open, paste {CONFIG_FILE} as the file name and press Enter"
    )
}

/// The sentence of a source turned off in the service's settings (item 496, W-09: "turned off in config.toml" said
/// neither where the file is nor which setting), with what to do and what will follow, in the future tense. On the
/// service `[vendors] adlx = "off"` reports `DisabledByConfig` (it switches both GPU vendors of the agent,
/// `perfy-collector` `agent_hub::configure_for`), read when the service starts; `rmsdk` and `pawnio` are read by the
/// hardware sensors service every minute, and a start after a boot first waits for the services to settle, so the
/// sentence says two minutes (item 499, review R499-3); `presentmon = "off"` stops frame capture without this
/// reason.
fn turned_off_sentence(id: &str) -> String {
    let open = open_config();
    let vendor = |key: &str, name: &str| {
        format!(
            "It is turned off in Perfy's service settings: the file {CONFIG_FILE} sets {key} to \"off\". To turn \
             {name} back on, {open}, replace \"off\" with \"auto\" on the {key} line and save the file. Perfy will \
             read {name}'s sensors again within two minutes."
        )
    };
    match id {
        "adlx" | "adl" | "nvml" => format!(
            "It is turned off in Perfy's service settings: the file {CONFIG_FILE} sets adlx to \"off\", which turns \
             off the readings of AMD and NVIDIA graphics cards. To turn them back on, {open}, replace \"off\" with \
             \"auto\" on the adlx line, save the file and restart Windows. Perfy will read the graphics cards again \
             after the restart."
        ),
        "pawnio" => vendor("pawnio", "PawnIO"),
        "rmsdk" => vendor("rmsdk", "the Ryzen Master SDK"),
        _ => format!(
            "It is turned off in Perfy's service settings, the file {CONFIG_FILE}. Changing it needs administrator \
             rights; Perfy will read it again when Windows restarts."
        ),
    }
}

/// The reason sentence of `reason` for the source `id`, with what to do when there is something to do; never the
/// Rust variant name. The one sentence of each state, for every page (item 496): About's Sources table, Components
/// and the Hardware support lines. A vendor component's reason names the component and the action (W-07); a source
/// gives some reasons a narrower meaning: `NotPresent` from PresentMon means that the Frame timing feature is not
/// installed (T4-UI). The reasons a vendor file's check gives (`perfy_win::vendor::Refusal::class`):
/// `VendorRuntimeMissing` is a Visual C++ runtime file missing from System32 (a missing vendor library is
/// `NotPresent`); `UnsafeDirectoryAcl` is a file or folder that is not admin-only, a reparse point or hard link, or
/// a foreign module loaded with the vendor's; `VersionNotAllowListed` includes the end of the signer window.
pub fn source_reason_sentence(id: &str, reason: ReasonCode) -> String {
    source_reason_sentence_in(AgentSession::Console, id, reason)
}

/// [`source_reason_sentence`] for a window in `session` (item 565): `NoAgentInSession` is worded for a window whose
/// session is not the one whose agent the collector counts ([`AgentSession::no_agent_sentence`]).
pub fn source_reason_sentence_in(session: AgentSession, id: &str, reason: ReasonCode) -> String {
    use ReasonCode::*;
    let c = component(id);
    let cap = capitalised(&c);
    // The files Perfy's setup installs: a changed one is repaired by the setup.
    let own = id == "presentmon";
    match (id, reason) {
        ("presentmon", NotPresent) => {
            "PresentMon, the Frame timing component of Perfy's setup, is not installed.".to_owned()
        }
        // Item 211: setup configures the Ryzen Master SDK's folder on an AMD CPU only; elsewhere the source has
        // nothing to read.
        ("rmsdk", NotPresent) => {
            "Not configured: the Ryzen Master SDK reads AMD CPUs only, and setup configures it on an AMD CPU."
                .to_owned()
        }
        // #181: the development console host started without `--frame-target`.
        ("presentmon", DisabledByConfig) => FRAME_TARGET_SENTENCE.to_owned(),
        (_, DisabledByConfig) => turned_off_sentence(id),
        (_, VendorRuntimeMissing) => format!(
            "{cap} needs a Microsoft Visual C++ runtime file that is missing from Windows' System32 folder; the \
             detail names it. Install the current Microsoft Visual C++ Redistributable for x64, then restart Windows."
        ),
        // `pawnio_helper`: Perfy's own modules, checked against their pins.
        ("pawnio", HashNotAllowListed) => format!(
            "Perfy's PawnIO modules are not the files Perfy installed, so Perfy does not use them. To fix it, \
             {REPAIR_PERFY}."
        ),
        (_, VersionNotAllowListed | SignatureInvalid | HashNotAllowListed) if own => format!(
            "{cap} is not the file Perfy installed, so Perfy does not use it. To fix it, {REPAIR_PERFY}."
        ),
        (_, VersionNotAllowListed) => format!(
            "{cap} is a version this release of Perfy does not accept; the detail gives the version found. Update \
             {c}; if it is already up to date, update Perfy."
        ),
        (_, SignatureInvalid) => format!(
            "{cap} is not signed by its publisher as Perfy expects, so Perfy does not use it. Reinstall {c} from its \
             publisher's website."
        ),
        (_, HashNotAllowListed) => format!(
            "This build of {c} is not one Perfy has checked, so Perfy does not use it. Update {c}; if it is already \
             up to date, update Perfy."
        ),
        (_, UnsafeDirectoryAcl) => format!(
            "Perfy does not use {c}, to protect this computer: its file or a folder above it can be changed without \
             administrator rights, or another program's file was loaded with it. The detail names the file: \
             reinstall {c} in its default folder, or close the program that file belongs to."
        ),
        ("pawnio" | "rmsdk", DriverNotRunning) => format!(
            "The driver of {c} is not running, and Perfy never starts a driver itself. Restart Windows; if the \
             driver is still stopped, reinstall {c}."
        ),
        (_, UnexpectedSideEffect) => format!(
            "{}, so Perfy turned it off as a precaution.",
            change_sentence(id)
        ),
        // DEC-173: the broker writes the registry value again at every recheck (60 s).
        (_, StopNotRecorded) => format!(
            "{}, so Perfy turned it off as a precaution; Perfy has not yet saved this decision and tries again every \
             minute.",
            change_sentence(id)
        ),
        (_, NoAgentInSession) => session.no_agent_sentence().to_owned(),
        (_, r) => generic_sentence(r).to_owned(),
    }
}

/// "Windows' drivers and services changed while PawnIO was starting, and Perfy cannot tell whether PawnIO made the
/// change" (item 496, W-03: the check cannot tell who made a change, so no text says the component made it).
fn change_sentence(id: &str) -> String {
    let short = crate::ui::off::short(id);
    let short = if id.is_empty() {
        "it".to_owned()
    } else {
        short
    };
    format!(
        "Windows' drivers and services changed while {short} was starting, and Perfy cannot tell whether {short} \
         made the change"
    )
}

/// The reason sentence of `reason` without a source ([`source_reason_sentence`] for "this component").
pub fn reason_sentence(reason: ReasonCode) -> String {
    source_reason_sentence("", reason)
}

/// The short phrase of `reason` for the source `id`, after "<source>: " on Now's cards (item 496, W-06: the cards
/// fell back to `ReasonCode::describe`, the logs' developer text). Every reason is listed, so a new reason gets its
/// words here; About's Sources table has the full sentence ([`source_reason_sentence`]).
pub fn reason_short(id: &str, reason: ReasonCode) -> String {
    reason_short_in(AgentSession::Console, id, reason)
}

/// [`reason_short`] for a window in `session` (item 565).
pub fn reason_short_in(session: AgentSession, id: &str, reason: ReasonCode) -> String {
    use ReasonCode::*;
    let c = component(id);
    let text = match reason {
        NotPresent => "not present on this computer",
        NotSupported => "not supported by the hardware or its driver",
        NeedsElevation => "needs administrator rights",
        NeedsUserSession => "needs a signed-in user",
        NoUserLoggedOn => "no user signed in",
        NoAgentInSession => session.no_agent_short(),
        VendorRuntimeMissing => {
            "a Visual C++ runtime file is missing: install the Visual C++ Redistributable"
        }
        VersionNotAllowListed if id == "presentmon" => "not the file Perfy installed: repair Perfy",
        VersionNotAllowListed => return format!("version of {c} not accepted: update it"),
        SignatureInvalid if id == "presentmon" => "not the file Perfy installed: repair Perfy",
        SignatureInvalid => return format!("{c} not signed as expected: reinstall it"),
        HashNotAllowListed if id == "pawnio" => "Perfy's PawnIO modules changed: repair Perfy",
        HashNotAllowListed if id == "presentmon" => "not the file Perfy installed: repair Perfy",
        HashNotAllowListed => {
            return format!("this build of {c} is not one Perfy has checked: update it");
        }
        UnsafeDirectoryAcl => {
            return format!("{c} not used, to protect this computer (About, Sources says why)");
        }
        DriverNotRunning if id == "pawnio" => "PawnIO driver not running",
        DriverNotRunning => "its driver is not running",
        UnexpectedSideEffect | StopNotRecorded => return crate::ui::off::short_state(id),
        BrokerNotRunning => "hardware sensors service not running",
        DisabledByConfig => "turned off in Perfy's service settings",
        BuiltWithoutFeature => "not part of this build",
        OsBuildNotAllowed => "not read on this Windows build",
        Hung => "stopped responding; Perfy retries it",
        Panicked => "failed; Perfy retries it",
        CrashLoop => "keeps failing; Perfy tries it again every 10 minutes",
        Contended => "another monitoring tool held the hardware bus; Perfy retries it",
        Transient => "a read failed; Perfy retries it",
        ExposedToNonAdmins => {
            "PawnIO is open to non-administrators: reinstall it without that option"
        }
        PartRestarting => "keeps failing; Perfy tries it again within the hour",
        RecordingStopped => "recording is stopped in Settings",
    };
    text.to_owned()
}

/// The agent's GPU vendors, as its merged GPU status names them (`perfy_agent::gpus::Vendor`): `adlx` for the AMD
/// source (ADLX and ADL), `nvml` for the NVIDIA one.
pub const GPU_VENDORS: [&str; 2] = ["adlx", "nvml"];

/// The vendor of the agent's GPU source `id` in the agent's merged GPU status: `adlx` for `adlx` and `adl` (both read
/// by the agent's AMD source), `nvml` for `nvml`; `None` for another source.
pub fn gpu_vendor(id: &str) -> Option<&'static str> {
    match id {
        "adlx" | "adl" => Some("adlx"),
        "nvml" => Some("nvml"),
        _ => None,
    }
}

/// One vendor's part of the agent's merged GPU status detail (`perfy_agent::gpus::merge_status`): "<vendor>:
/// <reason code>: <detail>".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VendorPart<'a> {
    pub vendor: &'static str,
    /// The part's reason; `None` when its code is not a reason name.
    pub reason: Option<ReasonCode>,
    /// The vendor's own detail.
    pub text: &'a str,
}

/// The name the agent writes for `reason` in its merged GPU status (the reason's Rust name, `{r:?}` in
/// `perfy_agent::gpus::merge_status`), read back, never shown (`the_reason_names_are_the_agents`).
const fn reason_name(reason: ReasonCode) -> &'static str {
    use ReasonCode::*;
    match reason {
        NotPresent => "NotPresent",
        NotSupported => "NotSupported",
        NeedsElevation => "NeedsElevation",
        NeedsUserSession => "NeedsUserSession",
        NoUserLoggedOn => "NoUserLoggedOn",
        NoAgentInSession => "NoAgentInSession",
        VendorRuntimeMissing => "VendorRuntimeMissing",
        VersionNotAllowListed => "VersionNotAllowListed",
        SignatureInvalid => "SignatureInvalid",
        HashNotAllowListed => "HashNotAllowListed",
        UnsafeDirectoryAcl => "UnsafeDirectoryAcl",
        DriverNotRunning => "DriverNotRunning",
        UnexpectedSideEffect => "UnexpectedSideEffect",
        BrokerNotRunning => "BrokerNotRunning",
        DisabledByConfig => "DisabledByConfig",
        BuiltWithoutFeature => "BuiltWithoutFeature",
        OsBuildNotAllowed => "OsBuildNotAllowed",
        Hung => "Hung",
        Panicked => "Panicked",
        CrashLoop => "CrashLoop",
        Contended => "Contended",
        Transient => "Transient",
        ExposedToNonAdmins => "ExposedToNonAdmins",
        PartRestarting => "PartRestarting",
        StopNotRecorded => "StopNotRecorded",
        RecordingStopped => "RecordingStopped",
    }
}

/// The vendors' parts of the agent's merged GPU status detail, in its order ("adlx: Hung: the ADLX sample of GPU 0 is
/// frozen: ...; nvml: SignatureInvalid: signer"); `None` for a detail of another form (the collector's own, for
/// example "no agent in the console session"). A part ends where "; <vendor>: " starts the next one: a vendor's
/// detail may hold "; " itself.
pub fn vendor_parts(detail: &str) -> Option<Vec<VendorPart<'_>>> {
    fn start(s: &str) -> Option<(&'static str, &str)> {
        GPU_VENDORS
            .iter()
            .find_map(|v| Some((*v, s.strip_prefix(v)?.strip_prefix(": ")?)))
    }
    let mut parts = Vec::new();
    let mut rest = detail;
    loop {
        let (vendor, body) = start(rest)?;
        let end = GPU_VENDORS
            .iter()
            .filter_map(|v| body.find(&format!("; {v}: ")))
            .min();
        let (own, next) = match end {
            Some(e) => (body.get(..e)?, body.get(e..)?.strip_prefix("; ")),
            None => (body, None),
        };
        let (code, text) = own.split_once(": ").unwrap_or((own, ""));
        // As the collector takes a peer's reason (security review of #120, L-1; item 648, BC-3896): no agent text
        // makes the window say that a safety stop is not recorded, that recording is stopped, that the service could
        // not query Windows, that no agent runs in the session or that Perfy tries a part again within the hour.
        let reason = ReasonCode::all()
            .iter()
            .copied()
            .find(|r| reason_name(*r) == code)
            .map(ReasonCode::received);
        parts.push(VendorPart {
            vendor,
            reason,
            text: if reason.is_some() { text } else { own },
        });
        match next {
            Some(n) => rest = n,
            None => return Some(parts),
        }
    }
}

/// A state of a GPU's samples that the agent's AMD source reports with a reason code that says something else
/// (item 309, sensors.md §5.4; `perfy_agent::gpu::stamp_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuSample {
    /// Degraded `Hung`: the driver repeats the same sample (its timestamp and values): the agent sends none of its
    /// values until they change. Nothing is restarted.
    Frozen,
    /// Degraded `NotSupported`: the driver does not advance ADLX's timestamp while the values change: the agent sends
    /// the values without the check of their age, for the rest of its ADLX session.
    Undated,
}

/// The agent's details of the [`GpuSample`] states up to the GPU's position in ADLX's list
/// (`perfy_agent::gpu::stamp_status`; `the_agent_still_writes_the_gpu_sample_details` reads it).
const FROZEN_DETAIL: &str = "the ADLX sample of GPU ";
const UNDATED_DETAIL: &str = "the driver does not advance the ADLX timestamp of GPU ";

impl VendorPart<'_> {
    /// The GPU sample state this part reports, with the GPU's position in ADLX's list when the detail gives it.
    pub fn gpu_sample(&self) -> Option<(GpuSample, Option<u32>)> {
        let (state, rest) = match (self.vendor, self.reason?) {
            ("adlx", ReasonCode::Hung) => {
                (GpuSample::Frozen, self.text.strip_prefix(FROZEN_DETAIL)?)
            }
            ("adlx", ReasonCode::NotSupported) => {
                (GpuSample::Undated, self.text.strip_prefix(UNDATED_DETAIL)?)
            }
            _ => return None,
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        Some((state, digits.parse().ok()))
    }
}

/// What the agent's merged GPU status says of the source `id` ([`gpu_vendor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuShare<'a> {
    /// Not one of the agent's GPU sources, or a detail that is not the agent's merged one.
    NotMerged,
    /// The status is another's: the detail has no part of `id` ([`is_own_part`]).
    OtherVendor(VendorPart<'a>),
    /// The part of `id`.
    Own(VendorPart<'a>),
}

/// Whether `part` of the agent's merged GPU status concerns the source `id`: a part of its vendor, except that the AMD
/// source's [`GpuSample`] states concern ADLX's values only. The agent still sends ADL's values while an ADLX sample is
/// frozen (`perfy_agent::gpu`, the ADL values are added after the ADLX check), and ADL's values have no timestamp to
/// keep (review of item 309, M1).
pub fn is_own_part(id: &str, part: &VendorPart<'_>) -> bool {
    gpu_vendor(id) == Some(part.vendor) && !(id == "adl" && part.gpu_sample().is_some())
}

/// The share of the source `id` in the agent's merged GPU status `detail`: the collector gives the agent's one GPU
/// status to each of its GPU sources (`adlx`, `adl`, `nvml`), so an AMD GPU's frozen sample also makes the NVIDIA
/// source Degraded.
pub fn gpu_share<'a>(id: &str, detail: &'a str) -> GpuShare<'a> {
    let (Some(_), Some(parts)) = (gpu_vendor(id), vendor_parts(detail)) else {
        return GpuShare::NotMerged;
    };
    match (parts.iter().find(|p| is_own_part(id, p)), parts.first()) {
        (Some(p), _) => GpuShare::Own(*p),
        (None, Some(p)) => GpuShare::OtherVendor(*p),
        (None, None) => GpuShare::NotMerged,
    }
}

/// The state of the agent's GPU source `id` itself, from its own part of the agent's merged GPU `status`
/// ([`gpu_share`]; decided 2026-11-18): what its status word and dot show. `None` keeps `status`: another source, a
/// detail that is not the merged one or a part whose reason is not known (no guess).
/// - A timestamp the driver does not keep ([`GpuSample::Undated`], the values still sent) is Ok; its reason line
///   says it.
/// - A frozen sample ([`GpuSample::Frozen`], the values withheld) is Degraded `Hung`, on `adlx` only.
/// - Any other part is a vendor that does not run (the agent lists a running vendor only with a sample state):
///   Unavailable with that part's reason; a vendor switched off ("nvml: DisabledByConfig: ", item 339) is then in
///   the Off standing and reads "Off".
/// - No part of `id` in a Degraded status (another vendor's state): Ok. The agent gives a vendor switched off a part
///   of its own since item 339; an older agent left it out, and such a vendor reads Ok.
///
/// The detail stays the merged one, so that the texts still find each part.
pub fn own_status(id: &str, status: &SourceStatus) -> Option<SourceStatus> {
    let (SourceStatus::Degraded { detail, .. } | SourceStatus::Unavailable { detail, .. }) = status
    else {
        return None;
    };
    match gpu_share(id, detail) {
        GpuShare::NotMerged => None,
        GpuShare::OtherVendor(_) => {
            matches!(status, SourceStatus::Degraded { .. }).then_some(SourceStatus::Ok)
        }
        GpuShare::Own(part) => match (part.gpu_sample(), part.reason) {
            (Some((GpuSample::Undated, _)), _) => Some(SourceStatus::Ok),
            (Some((GpuSample::Frozen, _)), _) => Some(SourceStatus::Degraded {
                reason: ReasonCode::Hung,
                detail: detail.clone(),
            }),
            (None, Some(reason)) => Some(SourceStatus::Unavailable {
                reason,
                detail: detail.clone(),
            }),
            (None, None) => None,
        },
    }
}

/// What a text report (`perfy report --hardware`'s Sources table, `perfy report`'s sources) says of the agent's GPU
/// source whose status is the agent's merged GPU status ([`own_words`], item 338).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnWords {
    /// Its own state ([`own_status`]): "ok", "ok, with a note" (a timestamp the driver does not keep), "off",
    /// "degraded" or "unavailable".
    pub word: &'static str,
    /// Each part of its own with its reason: "the driver repeats the same GPU sample (<the agent's detail>)" for a
    /// [`GpuSample`] state, else the reason's description with the vendor's detail in brackets.
    pub parts: Vec<(String, ReasonCode)>,
}

impl OwnWords {
    /// "<word>: <part>; <part>", each part written by `part`; the word alone without a part.
    pub fn text(&self, part: &dyn Fn(&str, ReasonCode) -> String) -> String {
        if self.parts.is_empty() {
            return self.word.to_owned();
        }
        let parts: Vec<String> = self.parts.iter().map(|(t, r)| part(t, *r)).collect();
        format!("{}: {}", self.word, parts.join("; "))
    }
}

/// The words of the agent's GPU source `id` for a text report, from its own part of the agent's merged GPU `status`,
/// as About, Components and Now show it: its own state and each part of its own; another vendor's part is left to
/// that vendor's line. `None` when [`own_status`] keeps the status (another source, a detail that is not the merged
/// one, a part whose reason is not known), and for a state other than Ok without a part of its own: the report then
/// says the status as received. `session` words a part whose reason is `NoAgentInSession` for a window that is not
/// in the session whose agent the collector counts (item 579); the console session gives the reason's description
/// byte for byte. Since item 648, [`vendor_parts`] reads an agent's `NoAgentInSession` part as `Transient` (only the
/// collector derives that reason), so no part of a merged detail reaches this wording.
pub fn own_words(session: AgentSession, id: &str, status: &SourceStatus) -> Option<OwnWords> {
    use crate::ui::tone::{Standing, standing};
    let own = own_status(id, status)?;
    let (SourceStatus::Degraded { detail, .. } | SourceStatus::Unavailable { detail, .. }) = status
    else {
        return None;
    };
    let parts: Vec<(String, ReasonCode)> = vendor_parts(detail)?
        .iter()
        .filter(|p| is_own_part(id, p))
        .filter_map(|p| {
            let reason = p.reason?;
            let what = p.gpu_sample().map_or_else(
                || part_reason_words(session, reason),
                |(state, _)| gpu_sample_phrase(state, None),
            );
            Some(if p.text.is_empty() {
                (what, reason)
            } else {
                (format!("{what} ({})", p.text), reason)
            })
        })
        .collect();
    let word = match (&own, standing(&own)) {
        (SourceStatus::Ok, _) if parts.is_empty() => "ok",
        (SourceStatus::Ok, _) => "ok, with a note",
        _ if parts.is_empty() => return None,
        (_, Standing::Off) => "off",
        (SourceStatus::Degraded { .. }, _) => "degraded",
        _ => "unavailable",
    };
    Some(OwnWords { word, parts })
}

/// The description of `reason` for a part of a text report ([`ReasonCode::describe`]), with `NoAgentInSession` worded
/// for `session` ([`AgentSession::no_agent_short`], the same text as the description in the console session).
fn part_reason_words(session: AgentSession, reason: ReasonCode) -> String {
    match reason {
        ReasonCode::NoAgentInSession => session.no_agent_short().to_owned(),
        r => r.describe().to_owned(),
    }
}

/// The sentence of a GPU sample state, naming the GPU `gpu` (as the window names it) when it is known.
pub fn gpu_sample_sentence(state: GpuSample, gpu: Option<&str>) -> String {
    match (state, gpu) {
        (GpuSample::Frozen, Some(g)) => {
            format!("The driver repeats the same sample of {g}; Perfy waits for new values.")
        }
        (GpuSample::Frozen, None) => {
            "The driver repeats the same GPU sample; Perfy waits for new values.".to_owned()
        }
        (GpuSample::Undated, Some(g)) => format!(
            "The driver gives no sample time for {g}; Perfy shows its values without checking their age."
        ),
        (GpuSample::Undated, None) => {
            "The driver gives no sample time; Perfy shows the GPU's values without checking their age."
                .to_owned()
        }
    }
}

/// The short phrase of a GPU sample state for Now's lines ("the driver repeats the same sample of <GPU>").
pub fn gpu_sample_phrase(state: GpuSample, gpu: Option<&str>) -> String {
    match (state, gpu) {
        (GpuSample::Frozen, Some(g)) => format!("the driver repeats the same sample of {g}"),
        (GpuSample::Frozen, None) => "the driver repeats the same GPU sample".to_owned(),
        (GpuSample::Undated, Some(g)) => format!("the driver gives no sample time for {g}"),
        (GpuSample::Undated, None) => "the driver gives no sample time".to_owned(),
    }
}

/// The sentence of one part of the agent's merged GPU status: a [`GpuSample`] state in its own words, with the GPU
/// named by `gpu_words` from its position in ADLX's list (the agent's "GPU 0" is a position no page shows), else the
/// reason's sentence with the vendor's detail in brackets, never the reason's code name; `None` for a part whose
/// reason is not known.
fn part_sentence(
    session: AgentSession,
    part: &VendorPart<'_>,
    gpu_words: &dyn Fn(u32) -> Option<String>,
) -> Option<String> {
    Some(match (part.gpu_sample(), part.reason?) {
        (Some((state, at)), _) => gpu_sample_sentence(state, at.and_then(gpu_words).as_deref()),
        (None, r) => with_detail(
            &source_reason_sentence_in(session, part.vendor, r),
            part.text,
        ),
    })
}

/// Why a console host captures no frames (#181; item 623, A-11, R-B-23): one wording on Now, Components and About,
/// with the step; the host's own detail, which says the same, is not repeated after it.
pub const FRAME_TARGET_SENTENCE: &str = "This console host captures frames only for a process given with \
     --frame-target <process ID> when it starts: restart it with that option to capture that process's frames.";
/// [`FRAME_TARGET_SENTENCE`] after "<source>: " on Now.
pub const FRAME_TARGET_PHRASE: &str = "this console host captures frames only for a process given with \
     --frame-target <process ID> when it starts: restart it with that option to capture that process's frames";

/// The label of a raw detail from the service, a vendor library or a page fault (item 498, W-15): such a detail is
/// shown verbatim, so the label says it is data for a bug report rather than a message to act on.
pub const TECHNICAL_DETAIL: &str = "Technical detail";

/// A reason sentence followed by the raw detail of the source, labelled so that it reads as data for a bug report
/// rather than as a message ([`TECHNICAL_DETAIL`]); the sentence alone when there is no detail.
pub fn with_detail(sentence: &str, detail: &str) -> String {
    if detail.is_empty() {
        sentence.to_owned()
    } else {
        format!("{sentence} {TECHNICAL_DETAIL}: {detail}")
    }
}

/// The reason line of the agent's GPU source `id` whose status detail is the agent's merged one ([`vendor_parts`]);
/// `None` otherwise, and when a part's reason is not known (the caller then keeps the merged reason and detail). The
/// parts of `id` ([`is_own_part`]) come first, each a sentence ([`part_sentence`]); the others follow, each headed
/// by the name of the source it concerns ("AMD GPU (ADLX): The driver repeats the same sample of ..."), so that a
/// row says what is its own and what is another's. `session` words `NoAgentInSession` for a window that is not in
/// the session whose agent the collector counts (item 579); since item 648, [`vendor_parts`] reads an agent's
/// `NoAgentInSession` part as `Transient`, so no part of a merged detail reaches that wording.
pub fn gpu_reason_line(
    session: AgentSession,
    id: &str,
    detail: &str,
    gpu_words: &dyn Fn(u32) -> Option<String>,
) -> Option<String> {
    gpu_vendor(id)?;
    let parts = vendor_parts(detail)?;
    let mut own = Vec::new();
    let mut others = Vec::new();
    for part in &parts {
        let sentence = part_sentence(session, part, gpu_words)?;
        if is_own_part(id, part) {
            own.push(sentence);
        } else {
            others.push(format!("{}: {sentence}", display_name(part.vendor)));
        }
    }
    own.extend(others);
    Some(own.join(" "))
}

/// The sentence of a reason that does not depend on the source ([`source_reason_sentence`] words the others with
/// the source's component; their texts here are its fallbacks and never name a component they do not know).
fn generic_sentence(reason: ReasonCode) -> &'static str {
    match reason {
        ReasonCode::NotPresent => "The device or data source is not present on this computer.",
        ReasonCode::NotSupported => "The hardware or its driver does not support this measurement.",
        ReasonCode::NeedsElevation => {
            "It needs administrator rights and runs in Perfy's hardware sensors service."
        }
        ReasonCode::NeedsUserSession => {
            "It needs an interactive user session and runs in the Perfy agent."
        }
        ReasonCode::NoUserLoggedOn => "No user is signed in.",
        ReasonCode::NoAgentInSession => AgentSession::Console.no_agent_sentence(),
        ReasonCode::VendorRuntimeMissing => {
            "A Microsoft Visual C++ runtime file it needs is missing from Windows' System32 folder: install the \
             current Microsoft Visual C++ Redistributable for x64, then restart Windows."
        }
        ReasonCode::VersionNotAllowListed => {
            "It is a version this release of Perfy does not accept: update it; if it is already up to date, update \
             Perfy."
        }
        ReasonCode::SignatureInvalid => {
            "It is not signed by its publisher as Perfy expects, so Perfy does not use it: reinstall it."
        }
        ReasonCode::HashNotAllowListed => {
            "This build is not one Perfy has checked, so Perfy does not use it: update it; if it is already up to \
             date, update Perfy."
        }
        ReasonCode::UnsafeDirectoryAcl => {
            "Perfy does not use it, to protect this computer: its file or a folder above it can be changed without \
             administrator rights, or another program's file was loaded with it."
        }
        ReasonCode::DriverNotRunning => {
            "The driver it needs is not running, and Perfy never starts a driver itself; restarting Windows usually \
             starts it."
        }
        ReasonCode::UnexpectedSideEffect => {
            "Windows' drivers and services changed while it was starting, so Perfy turned it off as a precaution."
        }
        ReasonCode::StopNotRecorded => {
            "Windows' drivers and services changed while it was starting, so Perfy turned it off as a precaution; \
             Perfy has not yet saved this decision and tries again every minute."
        }
        ReasonCode::BrokerNotRunning => {
            "Perfy's hardware sensors service is not running: start \"Perfy hardware sensors\" in Services."
        }
        ReasonCode::DisabledByConfig => "It is turned off in Perfy's service settings.",
        ReasonCode::BuiltWithoutFeature => "This build of Perfy does not include it.",
        ReasonCode::OsBuildNotAllowed => {
            "This release of Perfy reads it only on the Windows builds it was checked on, and this build is not one \
             of them; a later release may read it."
        }
        ReasonCode::Hung => "It stopped responding; Perfy retries it.",
        ReasonCode::Panicked => "It failed unexpectedly; Perfy retries it.",
        // BC-2751, #150: the broker and the frame-timing supervisor keep restarting it every `crash_loop_retry` (10
        // minutes). "Failing": a helper that ends with an error, a vendor library's for example, has not crashed.
        ReasonCode::CrashLoop => "It keeps failing; Perfy tries it again every 10 minutes.",
        ReasonCode::Contended => "Another monitoring tool held the hardware bus; Perfy retries it.",
        ReasonCode::Transient => "A read failed once; Perfy retries it.",
        ReasonCode::ExposedToNonAdmins => {
            "PawnIO is open to non-administrators: reinstall it without that option."
        }
        // W-05: the collector retries a part when the oldest of its exits leaves the last hour (`perfy-collector`
        // `exits::action`, D30, DEC-136).
        ReasonCode::PartRestarting => {
            "It keeps failing, so Perfy's service runs without it; Perfy tries it again when the first of these \
             failures is an hour old."
        }
        // #88, DEC-184: the card that turns it on again is Settings' History and recording.
        ReasonCode::RecordingStopped => {
            "Recording is stopped in Settings, History and recording; Perfy reads nothing until it is turned on \
             again there."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 623 (A-17, R-B-21): the Ryzen Master SDK's list is the catalogue's, Tctl left out only while another
    /// source reads it; and no sentence names the source by AMD's product name.
    #[test]
    fn the_rmsdk_list_is_the_catalogues_and_its_sentences_use_its_display_name() {
        assert_eq!(rmsdk_reads(false), lookup("rmsdk").feeds);
        assert_eq!(
            rmsdk_reads(true),
            "PPT, TDC, EDC, the HTC limit and voltages"
        );
        assert_eq!(display_name("rmsdk"), "Ryzen Master SDK");
        for &reason in ReasonCode::all() {
            let sentence = source_reason_sentence("rmsdk", reason);
            assert!(
                !sentence.contains("Monitoring SDK"),
                "{reason:?}: {sentence}"
            );
            let short = reason_short("rmsdk", reason);
            assert!(!short.contains("Monitoring SDK"), "{reason:?}: {short}");
        }
    }

    /// Item 211: the Ryzen Master SDK's NotPresent (its folder not configured, which setup does on an AMD CPU only)
    /// says why instead of "the device is not present"; its other reasons keep their sentences.
    #[test]
    fn the_rmsdk_not_present_sentence_says_it_reads_amd_cpus_only() {
        let sentence = source_reason_sentence("rmsdk", ReasonCode::NotPresent);
        assert!(sentence.contains("AMD CPUs only"), "{sentence}");
        assert_eq!(
            source_reason_sentence("pawnio", ReasonCode::NotPresent),
            reason_sentence(ReasonCode::NotPresent)
        );
    }

    /// Item 496 (W-07): a vendor component's reason names the component and what to do; Perfy's own files are
    /// repaired by the setup.
    #[test]
    fn a_vendor_reason_names_the_component_and_the_action() {
        use ReasonCode::*;
        let cases: [(&str, ReasonCode, &str, &str); 11] = [
            (
                "nvml",
                VersionNotAllowListed,
                "The NVIDIA graphics driver is a version",
                "Update the NVIDIA",
            ),
            (
                "adlx",
                SignatureInvalid,
                "The AMD graphics driver is not signed",
                "Reinstall the AMD",
            ),
            (
                "rmsdk",
                HashNotAllowListed,
                "This build of the Ryzen Master SDK",
                "Update the Ryzen Master SDK",
            ),
            (
                "rmsdk",
                UnsafeDirectoryAcl,
                "Perfy does not use the Ryzen Master SDK",
                "reinstall the Ryzen Master SDK",
            ),
            (
                "pawnio",
                DriverNotRunning,
                "The driver of PawnIO is not running",
                "reinstall PawnIO",
            ),
            (
                "pawnio",
                HashNotAllowListed,
                "Perfy's PawnIO modules are not the files",
                REPAIR_PERFY,
            ),
            (
                "presentmon",
                HashNotAllowListed,
                "PresentMon is not the file Perfy installed",
                REPAIR_PERFY,
            ),
            (
                "adl",
                VendorRuntimeMissing,
                "The AMD graphics driver needs a Microsoft Visual C++",
                "Redistributable",
            ),
            (
                "nvml",
                DisabledByConfig,
                CONFIG_FILE,
                "replace \"off\" with \"auto\" on the adlx line",
            ),
            // Item 499: the hardware sensors service reads its two switches every minute.
            (
                "pawnio",
                DisabledByConfig,
                "sets pawnio to \"off\"",
                "on the pawnio line and save the file. Perfy will read PawnIO's sensors again within two minutes.",
            ),
            (
                "rmsdk",
                DisabledByConfig,
                "sets rmsdk to \"off\"",
                "Perfy will read the Ryzen Master SDK's sensors again within two minutes.",
            ),
        ];
        for (id, reason, starts, action) in cases {
            let text = source_reason_sentence(id, reason);
            assert!(
                text.contains(starts) && text.contains(action),
                "{id} {reason:?}: {text}"
            );
            assert!(!text.contains("vendor component"), "{text}");
        }
    }

    /// Item 496 (W-03): the stop's reason says the drivers and services changed, never that the component made the
    /// change, which the check cannot know.
    #[test]
    fn the_safety_stop_reason_blames_no_one() {
        for r in [
            ReasonCode::UnexpectedSideEffect,
            ReasonCode::StopNotRecorded,
        ] {
            let text = source_reason_sentence("pawnio", r);
            assert!(
                text.starts_with("Windows' drivers and services changed while PawnIO was starting, and Perfy cannot tell"),
                "{text}"
            );
            assert!(!text.contains("changed the system"), "{text}");
        }
    }

    /// Item 496 (W-05): the part-restart sentence says the collector's retry rule (`perfy-collector` `exits`: a part
    /// is retried when the oldest of its exits leaves the last hour), and the card's phrase agrees with it.
    #[test]
    fn the_part_restart_texts_say_the_hourly_retry() {
        let text = reason_sentence(ReasonCode::PartRestarting);
        assert!(
            text.contains("when the first of these failures is an hour old"),
            "{text}"
        );
        assert!(reason_short("host-store", ReasonCode::PartRestarting).contains("within the hour"));
        let exits = include_str!("../../../perfy-collector/src/exits.rs");
        assert!(
            exits.contains("Duration::from_secs(3600)") || exits.contains("3_600"),
            "the hour of `exits`"
        );
    }

    /// Item 565 (BC-3513): the sentence and the card phrase of a missing agent depend on the window's session; every
    /// other reason reads the same in both.
    #[test]
    fn the_missing_agent_is_worded_for_the_window_s_session() {
        let reason = ReasonCode::NoAgentInSession;
        assert_eq!(
            source_reason_sentence_in(AgentSession::Console, "adlx", reason),
            "The Perfy agent is not running in this session."
        );
        assert_eq!(
            source_reason_sentence_in(AgentSession::Other, "adlx", reason),
            AgentSession::Other.no_agent_sentence()
        );
        assert_eq!(
            reason_short_in(AgentSession::Console, "adlx", reason),
            "the Perfy agent is not running in this session"
        );
        assert_eq!(
            reason_short_in(AgentSession::Other, "adlx", reason),
            AgentSession::Other.no_agent_short()
        );
        for &r in ReasonCode::all().iter().filter(|r| **r != reason) {
            assert_eq!(
                source_reason_sentence_in(AgentSession::Other, "adlx", r),
                source_reason_sentence("adlx", r),
                "{r:?}"
            );
            assert_eq!(
                reason_short_in(AgentSession::Other, "adlx", r),
                reason_short("adlx", r),
                "{r:?}"
            );
        }
    }

    /// Item 648 (BC-3896): the agent writes its merged GPU status detail, and only the collector derives
    /// `NoAgentInSession` (its own count of the console session's agents). A part of the detail with that reason
    /// therefore reads as a failed read (`Transient`, as `vendor_parts` takes a peer's reason) in a row's reason
    /// line and in a text report's own words, the same in both sessions, and never says that no agent runs (it
    /// replaces item 579's wording of such a part for the window's session). The parts of other reasons do not
    /// depend on the session.
    #[test]
    fn an_agents_merged_part_without_an_agent_reads_as_a_failed_read_in_both_sessions() {
        let detail = "adlx: NoAgentInSession; nvml: NoAgentInSession: late";
        let none = |_: u32| None;
        let line = |session| gpu_reason_line(session, "adlx", detail, &none).expect("a line");
        for session in [AgentSession::Console, AgentSession::Other] {
            assert_eq!(
                line(session),
                format!(
                    "{} NVIDIA GPU (NVML): {} {TECHNICAL_DETAIL}: late",
                    source_reason_sentence_in(session, "adlx", ReasonCode::Transient),
                    source_reason_sentence_in(session, "nvml", ReasonCode::Transient)
                ),
                "{session:?}"
            );
        }
        assert_eq!(line(AgentSession::Other), line(AgentSession::Console));
        let merged = SourceStatus::Unavailable {
            reason: ReasonCode::NoAgentInSession,
            detail: detail.to_owned(),
        };
        let words = |session, id| {
            own_words(session, id, &merged)
                .expect("words")
                .text(&|t, r| format!("{t} (code {})", r.code()))
        };
        let failed = ReasonCode::Transient.describe();
        for session in [AgentSession::Console, AgentSession::Other] {
            assert_eq!(
                words(session, "nvml"),
                format!("unavailable: {failed} (late) (code 22)"),
                "{session:?}"
            );
            assert_eq!(
                words(session, "adlx"),
                format!("unavailable: {failed} (code 22)"),
                "{session:?}"
            );
        }
        // Another reason reads the same in both sessions.
        let refused = SourceStatus::Unavailable {
            reason: ReasonCode::SignatureInvalid,
            detail: "nvml: SignatureInvalid: signer".to_owned(),
        };
        assert_eq!(
            own_words(AgentSession::Other, "nvml", &refused),
            own_words(AgentSession::Console, "nvml", &refused)
        );
        assert_eq!(
            gpu_reason_line(
                AgentSession::Other,
                "nvml",
                "nvml: SignatureInvalid: signer",
                &none
            ),
            gpu_reason_line(
                AgentSession::Console,
                "nvml",
                "nvml: SignatureInvalid: signer",
                &none
            )
        );
    }

    /// Item 496 (W-06): every reason has a card phrase of its own, without the internal words of the logs' developer
    /// texts (`ReasonCode::describe`).
    #[test]
    fn every_reason_has_a_card_phrase_without_internal_words() {
        for &r in ReasonCode::all() {
            let phrase = reason_short("pawnio", r);
            assert!(!phrase.is_empty(), "{r:?}");
            for word in ["allow-list", "broker", "helper", "hash", "collector"] {
                assert!(!phrase.contains(word), "{r:?}: {phrase}");
            }
        }
    }

    /// #181: the development console host without `--frame-target` lists `presentmon` as DisabledByConfig; the
    /// window says why, never "turned off in config.toml", which it is not.
    #[test]
    fn frame_timing_without_a_target_is_not_called_a_config_toml_setting() {
        let sentence = source_reason_sentence("presentmon", ReasonCode::DisabledByConfig);
        let phrase = crate::ui::pages::now::reason_phrase(
            AgentSession::Console,
            "presentmon",
            Some(ReasonCode::DisabledByConfig),
        );
        assert!(
            sentence.contains("--frame-target") && phrase.contains("--frame-target"),
            "{sentence} / {phrase}"
        );
    }

    /// Item 619 (BC-3787): the two states that share their reason with another state of the service are read from
    /// the collector's detail, for the broker's sources only; the broker's switch in `config.toml`, a broker that
    /// does not answer and any other source keep their reason's words.
    #[test]
    fn a_broker_link_is_read_from_its_own_detail_only() {
        use perfy_model::source_names::{BROKER_NOT_CONNECTED, BROKER_NOT_QUERIED};
        let unavailable = |reason, detail: &str| SourceStatus::Unavailable {
            reason,
            detail: detail.to_owned(),
        };
        let queried = format!("{BROKER_NOT_QUERIED}: Win32 error 5");
        let cases = [
            (
                "pawnio",
                unavailable(ReasonCode::DisabledByConfig, BROKER_NOT_CONNECTED),
                Some(BrokerLink::NotConnected),
            ),
            (
                "rmsdk",
                unavailable(ReasonCode::BrokerNotRunning, &queried),
                Some(BrokerLink::NotQueried),
            ),
            (
                "pawnio",
                unavailable(ReasonCode::DisabledByConfig, "[vendors] pawnio = \"off\""),
                None,
            ),
            (
                "rmsdk",
                unavailable(ReasonCode::BrokerNotRunning, "the pipe is not open"),
                None,
            ),
            (
                "rmsdk",
                unavailable(ReasonCode::Transient, BROKER_NOT_CONNECTED),
                None,
            ),
            (
                "presentmon",
                unavailable(ReasonCode::DisabledByConfig, BROKER_NOT_CONNECTED),
                None,
            ),
            (
                "pawnio",
                SourceStatus::Disabled {
                    reason: ReasonCode::DisabledByConfig,
                },
                None,
            ),
        ];
        let got: Vec<_> = cases
            .iter()
            .map(|(id, status, _)| broker_link(id, status))
            .collect();
        let expected: Vec<_> = cases.iter().map(|(_, _, link)| *link).collect();
        assert_eq!(got, expected);
    }

    /// Item 619: each state's words say who acts and how, and neither says that the service is not installed.
    #[test]
    fn a_broker_link_never_says_not_installed() {
        for link in [BrokerLink::NotConnected, BrokerLink::NotQueried] {
            for text in [link.sentence(), link.short()] {
                assert!(!text.contains("not installed"), "{text}");
            }
        }
    }

    /// Item 647 (BC-3900): a status that lists no source was sent before the service published its sources'
    /// statuses, in every session and state, except on a console host's window once the host runs (started with
    /// `--source none`); a status that lists sources is known in every state, Starting included (item 647 review).
    #[test]
    fn a_status_before_the_sources_are_published_is_pending() {
        use crate::ui::agent_session::AgentSession;
        use perfy_wire::ui::ServiceState::{Running, Starting, Stopping};
        assert_eq!(
            [
                status_pending(Starting, 0, AgentSession::Console),
                status_pending(Starting, 3, AgentSession::Other),
                status_pending(Starting, 0, AgentSession::ConsoleHost),
                status_pending(Running, 0, AgentSession::Console),
                status_pending(Stopping, 0, AgentSession::Other),
                status_pending(Running, 0, AgentSession::ConsoleHost),
                status_pending(Running, 3, AgentSession::Console),
                status_pending(Stopping, 3, AgentSession::Console),
            ],
            [true, false, true, true, true, false, false, false]
        );
    }

    /// Item 619 review (BC-3786): on a console host's window a missing broker entry is a console host of another
    /// source than native, which reads no hardware; elsewhere it stays the service manager's not-installed answer,
    /// and an agent source keeps its own cause.
    #[test]
    fn a_console_host_s_missing_broker_entry_is_not_read_by_it() {
        use crate::ui::agent_session::AgentSession;
        assert_eq!(
            [
                unlisted("pawnio", false, AgentSession::ConsoleHost),
                unlisted("rmsdk", true, AgentSession::ConsoleHost),
                unlisted("pawnio", false, AgentSession::Console),
                unlisted("rmsdk", false, AgentSession::Other),
                unlisted("nvml", true, AgentSession::ConsoleHost),
                unlisted("pdh", false, AgentSession::ConsoleHost),
            ],
            [
                Unlisted::NotReadByConsoleHost,
                Unlisted::NotReadByConsoleHost,
                Unlisted::BrokerNotInstalled,
                Unlisted::BrokerNotInstalled,
                Unlisted::NoAgent,
                Unlisted::NotInThisService,
            ]
        );
        for text in [CONSOLE_NOT_NATIVE, CONSOLE_NOT_NATIVE_SHORT] {
            assert!(!text.contains("not installed"), "{text}");
        }
    }

    /// Item 546 (BC-3459): Explain's missing-source lines, which the collector writes, name each source as About's
    /// Sources table names its row (the display name of the source's id), followed by the part for a row that holds
    /// two of them ("Board sensors (PawnIO), CPU temperature (Tctl)"). They named 18 of the 19 sources otherwise
    /// ("PDH GPU counters" for the row "GPU and disk counters"), so a reader sent to About, Sources found no row of
    /// that name. The table is `perfy_model::source_names`, re-exported here (its own tests are there); this fails
    /// when the window and Explain name a source differently.
    #[test]
    fn explain_names_each_source_by_its_about_sources_row() {
        for source in perfy_analyze::signals::Source::ALL {
            let id = source.id();
            let row = display_name(id);
            let name = source.name();
            assert!(!lookup(id).name.is_empty(), "{source:?}: no row for {id}");
            assert!(
                name == row || name.starts_with(&format!("{row}, ")),
                "{source:?}: Explain writes {name:?}, About shows {row:?}"
            );
        }
    }

    /// BC-2751, #150: a crash loop is retried every 10 minutes by the broker's supervisor
    /// (`Timings::crash_loop_retry`) and the frame-timing supervisor (`Limits::crash_loop_retry`); the sentence
    /// once said Perfy stopped restarting it, then "about once a minute" (the longest backoff before #150).
    #[test]
    fn the_crash_loop_sentence_says_perfy_keeps_restarting() {
        let text = reason_sentence(ReasonCode::CrashLoop);
        assert!(text.contains("tries it again every 10 minutes"), "{text}");
        assert!(
            !text.contains("crash"),
            "a helper that fails has not crashed: {text}"
        );
        let supervisor = include_str!("../../../perfy-broker/src/broker/supervisor.rs");
        assert!(supervisor.contains("crash_loop_retry: Duration::from_secs(600)"));
        let frames = include_str!("../../../perfy-collect/src/frametiming/supervisor.rs");
        assert!(frames.contains("crash_loop_retry: Duration::from_secs(600)"));
    }

    #[test]
    fn every_reason_is_a_sentence_without_its_variant_name() {
        for code in 0..=64u16 {
            let Some(r) = ReasonCode::from_code(code) else {
                continue;
            };
            for id in [
                "",
                "pawnio",
                "rmsdk",
                "adlx",
                "nvml",
                "presentmon",
                "emi",
                "future",
            ] {
                let text = source_reason_sentence(id, r);
                assert!(
                    text.ends_with('.') && text.starts_with(|c: char| c.is_ascii_uppercase()),
                    "{id}: {text}"
                );
                assert!(!text.contains(&format!("{r:?}")), "{text}");
            }
        }
    }

    /// The agent's merged GPU status details as the agent writes them (`perfy_agent::gpus::merge_status`,
    /// `perfy_agent::gpu::stamp_status`).
    const FROZEN: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values \
                          changed for 3 reads in a row; its values are not sent";
    const UNDATED: &str = "adlx: NotSupported: the driver does not advance the ADLX timestamp of GPU 1 while its \
                           values change; its values are sent without that check until the session reopens";

    /// The code lines of a Rust source, without its comment lines.
    fn code_lines(source: &str) -> String {
        source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Item 309: the window reads the vendors, the reasons and the GPU sample states from the agent's texts; this
    /// fails when the agent words them otherwise (its code, not its comments), joins the parts otherwise or has
    /// another number of vendors.
    #[test]
    fn the_agent_still_writes_the_gpu_sample_details() {
        let gpu = code_lines(include_str!("../../../perfy-agent/src/gpu.rs"));
        assert!(gpu.contains(&format!("\"{FROZEN_DETAIL}{{gpu}} is frozen")));
        assert!(gpu.contains(&format!("\"{UNDATED_DETAIL}{{gpu}} while")));
        let gpus = code_lines(include_str!("../../../perfy-agent/src/gpus.rs"));
        assert!(gpus.contains("format!(\"{n}: {r:?}: {d}\")"));
        assert!(gpus.contains(".join(\"; \")"));
        let main = code_lines(include_str!("../../../perfy-agent/src/main.rs"));
        assert_eq!(
            main.matches("gpus::Vendor::new(").count(),
            GPU_VENDORS.len()
        );
        for vendor in GPU_VENDORS {
            assert!(
                main.contains(&format!("gpus::Vendor::new(\"{vendor}\"")),
                "{vendor}"
            );
        }
    }

    /// Item 309: the agent writes each reason by its `Debug` form (`{r:?}`); the window reads it back through
    /// `reason_name`, which gives every code that form.
    #[test]
    fn the_reason_names_are_the_agents() {
        for r in ReasonCode::all() {
            assert_eq!(reason_name(*r), format!("{r:?}"));
        }
    }

    /// Item 309: a merged detail splits into its vendors' parts at "; <vendor>: " only, so a vendor's detail that
    /// holds "; " stays whole; a detail of another form is not the agent's merged one.
    #[test]
    fn a_merged_gpu_detail_splits_into_its_vendors_parts() {
        let two = format!("{UNDATED}; nvml: SignatureInvalid: signer");
        let parts = vendor_parts(&two).expect("parts");
        assert_eq!(parts.len(), 2);
        assert_eq!(
            (parts[0].vendor, parts[0].reason),
            ("adlx", Some(ReasonCode::NotSupported))
        );
        assert!(
            parts[0].text.ends_with("until the session reopens"),
            "{}",
            parts[0].text
        );
        assert_eq!(
            parts[1],
            VendorPart {
                vendor: "nvml",
                reason: Some(ReasonCode::SignatureInvalid),
                text: "signer"
            }
        );
        assert_eq!(parts[0].gpu_sample(), Some((GpuSample::Undated, Some(1))));
        assert_eq!(parts[1].gpu_sample(), None);
        let frozen = vendor_parts(FROZEN).expect("parts");
        assert_eq!(frozen[0].gpu_sample(), Some((GpuSample::Frozen, Some(0))));
        assert_eq!(vendor_parts("no agent in the console session"), None);
        assert_eq!(vendor_parts(""), None);
        // A Hung part of another form (a hung vendor library) is no frozen sample.
        let hung = vendor_parts("adlx: Hung: the read did not return").expect("parts");
        assert_eq!(hung[0].gpu_sample(), None);
    }

    /// Item 309 (BC-2751, BC-390, BC-3041): a frozen sample and a timestamp the driver does not keep are said in
    /// their own words, never "Perfy retries it" (nothing restarts) or "does not support this measurement" (the
    /// values still come), never with the reason's code name, and the GPU by the window's words instead of its
    /// position in ADLX's list. A row's own parts come first; another's part is headed by that source's name (review
    /// minor 3): the ADLX sample states on `adl`'s row too (review M1).
    #[test]
    fn the_gpu_reason_lines_say_what_happens() {
        let named = |n: u32| (n == 0).then(|| "AMD Radeon RX 9070".to_owned());
        let line = |id: &str, detail: &str| {
            gpu_reason_line(AgentSession::Console, id, detail, &named).expect("a line")
        };
        const NAMED: &str =
            "The driver repeats the same sample of AMD Radeon RX 9070; Perfy waits for new values.";
        assert_eq!(line("adlx", FROZEN), NAMED);
        assert_eq!(
            line("adlx", UNDATED),
            "The driver gives no sample time; Perfy shows the GPU's values without checking their age."
        );
        assert_eq!(line("adl", FROZEN), format!("AMD GPU (ADLX): {NAMED}"));
        assert_eq!(line("nvml", FROZEN), format!("AMD GPU (ADLX): {NAMED}"));
        let refused = with_detail(
            &source_reason_sentence("nvml", ReasonCode::SignatureInvalid),
            "signer",
        );
        let refused = refused.as_str();
        assert_eq!(
            line("nvml", &format!("{FROZEN}; nvml: SignatureInvalid: signer")),
            format!("{refused} AMD GPU (ADLX): {NAMED}")
        );
        assert_eq!(
            line("adlx", &format!("{FROZEN}; nvml: SignatureInvalid: signer")),
            format!("{NAMED} NVIDIA GPU (NVML): {refused}")
        );
        for text in [line("adlx", FROZEN), line("adlx", UNDATED)] {
            for wrong in [
                "retries",
                "does not support",
                "Hung",
                "NotSupported",
                "GPU 0",
                "GPU 1",
            ] {
                assert!(!text.contains(wrong), "{text}");
            }
        }
        assert_eq!(
            gpu_reason_line(AgentSession::Console, "pawnio", FROZEN, &named),
            None
        );
        assert_eq!(
            gpu_reason_line(
                AgentSession::Console,
                "adlx",
                "no agent in the console session",
                &named
            ),
            None
        );
        // A part whose reason is not known: no line of parts, the caller keeps the merged reason and detail.
        assert_eq!(
            gpu_reason_line(AgentSession::Console, "adlx", "adlx: Odd: text", &named),
            None
        );
    }

    /// Item 309: the collector gives the agent's one GPU status to `adlx`, `adl` and `nvml`; each source's share is
    /// its own vendor's part, else another's; the ADLX sample states are not `adl`'s (review M1).
    #[test]
    fn each_gpu_source_takes_its_own_vendors_part() {
        let both = format!("{FROZEN}; nvml: SignatureInvalid: signer");
        assert!(matches!(gpu_share("adlx", &both), GpuShare::Own(p) if p.vendor == "adlx"));
        assert!(matches!(gpu_share("adl", &both), GpuShare::OtherVendor(p) if p.vendor == "adlx"));
        let refused = "adlx: VendorRuntimeMissing: amdadlx64.dll not found";
        assert!(matches!(gpu_share("adl", refused), GpuShare::Own(p) if p.vendor == "adlx"));
        assert!(matches!(gpu_share("nvml", &both), GpuShare::Own(p) if p.vendor == "nvml"));
        assert!(
            matches!(gpu_share("nvml", FROZEN), GpuShare::OtherVendor(p) if p.vendor == "adlx")
        );
        assert_eq!(gpu_share("pawnio", FROZEN), GpuShare::NotMerged);
        assert_eq!(gpu_share("adlx", "signer"), GpuShare::NotMerged);
    }

    /// Decision of 2026-11-18 (item 309): each GPU source shows its own state. An unkept timestamp is Ok, a frozen
    /// sample Degraded on `adlx` only, another vendor's part Ok, a refused vendor Unavailable with its own reason; a
    /// detail that cannot be split, or a part whose reason is unknown, keeps the merged status.
    #[test]
    fn each_gpu_source_shows_its_own_state() {
        let degraded = |reason, detail: &str| SourceStatus::Degraded {
            reason,
            detail: detail.to_owned(),
        };
        let undated = degraded(ReasonCode::NotSupported, UNDATED);
        assert_eq!(own_status("adlx", &undated), Some(SourceStatus::Ok));
        assert_eq!(own_status("adl", &undated), Some(SourceStatus::Ok));
        assert_eq!(own_status("nvml", &undated), Some(SourceStatus::Ok));
        let frozen = degraded(ReasonCode::Hung, FROZEN);
        assert_eq!(own_status("adlx", &frozen), Some(frozen.clone()));
        assert_eq!(own_status("adl", &frozen), Some(SourceStatus::Ok));
        let both = format!("{FROZEN}; nvml: SignatureInvalid: signer");
        let refused = degraded(ReasonCode::SignatureInvalid, &both);
        assert_eq!(
            own_status("nvml", &refused),
            Some(SourceStatus::Unavailable {
                reason: ReasonCode::SignatureInvalid,
                detail: both.clone()
            })
        );
        assert!(matches!(
            own_status("adlx", &refused),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::Hung,
                ..
            })
        ));
        let odd = degraded(ReasonCode::Hung, "the agent's detail of another form");
        assert_eq!(own_status("adlx", &odd), None);
        let unknown = degraded(ReasonCode::Hung, "adlx: Odd: text");
        assert_eq!(own_status("adlx", &unknown), None);
        assert_eq!(own_status("pawnio", &frozen), None);
        assert_eq!(own_status("adlx", &SourceStatus::Ok), None);
        // A peer's text cannot make a GPU source read as a safety stop not recorded (security review of #120, L-1).
        let stop = degraded(ReasonCode::Transient, "nvml: StopNotRecorded: x");
        assert!(matches!(
            own_status("nvml", &stop),
            Some(SourceStatus::Unavailable {
                reason: ReasonCode::Transient,
                ..
            })
        ));
    }

    /// Item 339: the agent gives a vendor switched off a part without a detail ("nvml: DisabledByConfig: ",
    /// `perfy_agent::gpus::merge_status`). Its sources are in the Off standing with the configuration's sentence and
    /// the reports' "off" word; the running vendor's sources stay Ok.
    #[test]
    fn a_gpu_vendor_switched_off_reads_off_by_its_own_part() {
        use crate::ui::tone::{Standing, standing};
        let detail = format!("{FROZEN}; nvml: DisabledByConfig: ");
        let parts = vendor_parts(&detail).expect("parts");
        assert_eq!(
            parts[1],
            VendorPart {
                vendor: "nvml",
                reason: Some(ReasonCode::DisabledByConfig),
                text: ""
            }
        );
        let merged = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: detail.clone(),
        };
        let nvml = own_status("nvml", &merged).expect("its own state");
        assert_eq!(standing(&nvml), Standing::Off);
        assert_eq!(
            own_status("adl", &merged),
            Some(SourceStatus::Ok),
            "the AMD vendor runs"
        );
        let none = |_: u32| None;
        assert!(
            gpu_reason_line(AgentSession::Console, "nvml", &detail, &none)
                .expect("a line")
                .starts_with(&format!(
                    "{} AMD GPU (ADLX): ",
                    source_reason_sentence("nvml", ReasonCode::DisabledByConfig)
                ))
        );
        let words = own_words(AgentSession::Console, "nvml", &merged).expect("words");
        assert_eq!(
            words.text(&|t, r| format!("{t} (code {})", r.code())),
            "off: disabled in the configuration (code 15)"
        );
        // Alone beside a running vendor: Degraded only to carry the part.
        let alone = SourceStatus::Degraded {
            reason: ReasonCode::DisabledByConfig,
            detail: "nvml: DisabledByConfig: ".to_owned(),
        };
        assert_eq!(own_status("adlx", &alone), Some(SourceStatus::Ok));
        assert_eq!(
            own_status("nvml", &alone).map(|s| standing(&s)),
            Some(Standing::Off)
        );
    }
}
