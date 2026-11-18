//! Display names of the collector's sources and what each feeds ("AMD GPU (ADLX) · adlx": "GPU temperatures, clocks,
//! fan, VRAM"), and one sentence per reason code, for About's Sources table and Components (UIR-17) and the reasons on Now.
//!
//! Owner: Phase 1 track N2 (docs/design/ui-review-2026-10-06.md §6).

use perfy_model::status::ReasonCode;

/// A source of the catalogue: its id, the name users recognise, and what is lost when it is not Ok.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceName {
    pub id: &'static str,
    pub name: &'static str,
    pub feeds: &'static str,
}

const fn s(id: &'static str, name: &'static str, feeds: &'static str) -> SourceName {
    SourceName { id, name, feeds }
}

/// Every source of the metric catalogue (`perfy_model::metrics::METRICS`), in the order of the catalogue.
pub const SOURCES: [SourceName; 24] = [
    s(
        "pdh-cpu",
        "CPU counters",
        "CPU load, utility, clocks and parking",
    ),
    s("emi", "CPU energy meter", "CPU package and core power"),
    s(
        "rmsdk",
        "Ryzen Master SDK",
        "Tctl, PPT, TDC, EDC, the HTC limit and voltages",
    ),
    s(
        "pawnio",
        "Board sensors (PawnIO)",
        "CPU, board and DIMM temperatures, voltages and fans",
    ),
    s("kraken", "AIO cooler", "Coolant temperature, pump and fan"),
    s("pdh-mem", "Memory counters", "Memory use, commit and cache"),
    s(
        "pdh-tz",
        "ACPI thermal zones",
        "The temperatures the firmware reports per thermal zone",
    ),
    s(
        "nt-proc",
        "Process and scheduler counters",
        "Process count, ready queue, context switches and the busiest thread",
    ),
    s(
        "pdh",
        "GPU and disk counters",
        "GPU engine load and memory, disk activity, throughput and latency",
    ),
    s(
        "d3dkmt",
        "GPU kernel interface",
        "GPU temperature and evicted memory",
    ),
    s(
        "adlx",
        "AMD GPU (ADLX)",
        "GPU temperatures, clocks, power, fan and VRAM",
    ),
    s("adl", "AMD GPU (ADL)", "GPU memory controller load"),
    s(
        "nvml",
        "NVIDIA GPU (NVML)",
        "GPU load, memory controller load, temperature, clocks, power, fan, VRAM, clock limits and PCIe traffic",
    ),
    s(
        "nvme",
        "NVMe health",
        "NVMe temperature, wear and error counters",
    ),
    s(
        "ata",
        "SATA health (SMART)",
        "SATA drive temperature and error counters",
    ),
    s(
        "iphlp",
        "Network adapters",
        "Network throughput, errors and link speed",
    ),
    s("wlan", "Wi-Fi", "Wi-Fi signal strength"),
    s(
        "collector",
        "Perfy collector",
        "The collector's own CPU time, memory, handles and threads",
    ),
    s(
        "agent",
        "Perfy agent",
        "Game Mode, input activity and the foreground application",
    ),
    s(
        "analytics",
        "Workload classifier",
        "Workload, limiter and confidence",
    ),
    s(
        "presentmon",
        "Frame timing (PresentMon)",
        "Frame rate, frame times and latencies",
    ),
    s("volume", "Drive space", "How full each disk's drives are"),
    // Catalogue rows of LAP-02 (laptop.md section 5.6 names); on a desktop `battery` reports no battery.
    s(
        "power",
        "Windows power state",
        "Effective power mode and Energy saver",
    ),
    s(
        "battery",
        "Battery",
        "Power source, battery charge, charge rate, capacity and cycles",
    ),
];

/// The parts of the collector host that report a status of their own while the host runs without them (R28-F02;
/// `perfy-collector` `exits::Cause::part`, D30): not catalogue sources, but named the same way.
pub const HOST_PARTS: [SourceName; 2] = [
    s(
        "host-runtime",
        "Collector runtime",
        "Every sampled sensor: the collector runs without its sampling",
    ),
    s(
        "host-store",
        "Collector store",
        "Measurements: the collector stores nothing while it runs without its store",
    ),
];

/// The display name and feeds of `id`; an unknown source (an older or newer collector) keeps its id.
pub fn lookup(id: &str) -> SourceName {
    SOURCES
        .iter()
        .chain(HOST_PARTS.iter())
        .copied()
        .find(|s| s.id == id)
        .unwrap_or(SourceName {
            id: "",
            name: "",
            feeds: "",
        })
}

/// "AMD GPU (ADLX)", or the id itself for a source this window does not know.
pub fn display_name(id: &str) -> String {
    let known = lookup(id);
    if known.name.is_empty() {
        id.to_owned()
    } else {
        known.name.to_owned()
    }
}

/// Whether the agent of the console session provides the source.
pub fn needs_agent(id: &str) -> bool {
    matches!(id, "adlx" | "adl" | "nvml" | "kraken" | "agent")
}

/// The broker's sources: the service lists them only while the Perfy broker service (the hardware sensors service
/// of the setup) is installed (`perfy-collector` `broker_client::service_providers`, SIDE-01).
pub const BROKER_SOURCES: [&str; 2] = ["rmsdk", "pawnio"];

/// Why the service's status has no entry for a source the window knows (T4-UI): the cause is said from what is
/// known, not from the missing entry alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlisted {
    /// A source of the agent ([`needs_agent`]) while the status says no agent runs in the session.
    NoAgent,
    /// A broker source ([`BROKER_SOURCES`]): the Perfy broker service is not installed.
    BrokerNotInstalled,
    /// Any other source: this service does not report it (an older build than the window).
    NotInThisService,
}

/// Why the status lists no entry for `id`, with `no_agent_in_session` from the same status.
pub fn unlisted(id: &str, no_agent_in_session: bool) -> Unlisted {
    if needs_agent(id) && no_agent_in_session {
        Unlisted::NoAgent
    } else if BROKER_SOURCES.contains(&id) {
        Unlisted::BrokerNotInstalled
    } else {
        Unlisted::NotInThisService
    }
}

/// The reason sentence of `reason` for the source `id` ([`reason_sentence`]), where a source gives the reason a
/// narrower meaning: `NotPresent` from PresentMon means that the Frame timing feature is not installed (T4-UI; the
/// Sources table said "The device or data source is not present on this computer.").
pub fn source_reason_sentence(id: &str, reason: ReasonCode) -> &'static str {
    match (id, reason) {
        ("presentmon", ReasonCode::NotPresent) => {
            "PresentMon, the Frame timing component of Perfy's setup, is not installed."
        }
        // Item 211: setup configures the Ryzen Master SDK's folder on an AMD CPU only; elsewhere the source has
        // nothing to read.
        ("rmsdk", ReasonCode::NotPresent) => {
            "Not configured: AMD's Ryzen Master Monitoring SDK reads AMD CPUs only, and setup configures it on an AMD CPU."
        }
        // #181: the development console host started without `--frame-target`.
        ("presentmon", ReasonCode::DisabledByConfig) => {
            "This collector captures frames only for a process given with --frame-target."
        }
        _ => reason_sentence(reason),
    }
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
        let reason = ReasonCode::all()
            .iter()
            .copied()
            .find(|r| reason_name(*r) == code);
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

/// What the agent's merged GPU status says of the vendor of the source `id` ([`gpu_vendor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuShare<'a> {
    /// Not one of the agent's GPU sources, or a detail that is not the agent's merged one.
    NotMerged,
    /// The status is another vendor's: the detail has no part of `id`'s vendor.
    OtherVendor(VendorPart<'a>),
    /// The part of `id`'s vendor.
    Own(VendorPart<'a>),
}

/// The share of the source `id` in the agent's merged GPU status `detail`: the collector gives the agent's one GPU
/// status to each of its GPU sources (`adlx`, `adl`, `nvml`), so an AMD GPU's frozen sample also makes the NVIDIA
/// source Degraded.
pub fn gpu_share<'a>(id: &str, detail: &'a str) -> GpuShare<'a> {
    let (Some(own), Some(parts)) = (gpu_vendor(id), vendor_parts(detail)) else {
        return GpuShare::NotMerged;
    };
    match (parts.iter().find(|p| p.vendor == own), parts.first()) {
        (Some(p), _) => GpuShare::Own(*p),
        (None, Some(p)) => GpuShare::OtherVendor(*p),
        (None, None) => GpuShare::NotMerged,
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

/// The reason line of the agent's GPU source `id` whose status detail is the agent's merged one ([`vendor_parts`]);
/// `None` otherwise. Each vendor's part is a sentence: a [`GpuSample`] state in its own words, with the GPU named by
/// `gpu_name` from its position in ADLX's list (the agent's "GPU 0" is a position no page shows), else the reason's
/// sentence and the vendor's detail in brackets, never the reason's code name. A part is headed by its vendor
/// ("adlx: ... nvml: ...") when the detail has several, or when it is not the vendor of `id`.
pub fn gpu_reason_line(
    id: &str,
    detail: &str,
    gpu_name: &dyn Fn(u32) -> Option<String>,
) -> Option<String> {
    let own = gpu_vendor(id)?;
    let parts = vendor_parts(detail)?;
    let several = parts.len() > 1;
    let sentences: Vec<String> = parts
        .iter()
        .map(|p| {
            let sentence = match (p.gpu_sample(), p.reason) {
                (Some((state, at)), _) => {
                    gpu_sample_sentence(state, at.and_then(gpu_name).as_deref())
                }
                (None, Some(r)) if p.text.is_empty() => {
                    source_reason_sentence(p.vendor, r).to_owned()
                }
                (None, Some(r)) => format!(
                    "{} ({}).",
                    source_reason_sentence(p.vendor, r).trim_end_matches('.'),
                    p.text
                ),
                (None, None) => format!("Detail: {}", p.text),
            };
            if several || p.vendor != own {
                format!("{}: {sentence}", p.vendor)
            } else {
                sentence
            }
        })
        .collect();
    Some(sentences.join(" "))
}

/// One sentence for a reason code, with what to do when there is something to do; never the Rust variant name.
pub fn reason_sentence(reason: ReasonCode) -> &'static str {
    match reason {
        ReasonCode::NotPresent => "The device or data source is not present on this computer.",
        ReasonCode::NotSupported => "The hardware or its driver does not support this measurement.",
        ReasonCode::NeedsElevation => {
            "It needs administrator rights and runs in the Perfy broker service."
        }
        ReasonCode::NeedsUserSession => {
            "It needs an interactive user session and runs in the Perfy agent."
        }
        ReasonCode::NoUserLoggedOn => "No user is signed in.",
        ReasonCode::NoAgentInSession => "The Perfy agent is not running in this session.",
        ReasonCode::VendorRuntimeMissing => {
            "The vendor runtime is not installed (for AMD sources: the AMD display driver)."
        }
        ReasonCode::VersionNotAllowListed => {
            "The vendor component's version is not one Perfy accepts."
        }
        ReasonCode::SignatureInvalid => {
            "The vendor component's signature is invalid or not the expected signer's."
        }
        ReasonCode::HashNotAllowListed => "The vendor component is not a build Perfy accepts.",
        ReasonCode::UnsafeDirectoryAcl => {
            "A folder on its path can be changed by non-administrators, so Perfy does not load it."
        }
        ReasonCode::DriverNotRunning => "The driver it needs is not running.",
        ReasonCode::UnexpectedSideEffect => {
            "The vendor component changed the system configuration, so Perfy stopped using it."
        }
        // DEC-173: the broker writes the mark again at every recheck (60 s).
        ReasonCode::StopNotRecorded => {
            "The vendor component changed the system configuration, so Perfy stopped using it; the stop is not \
             recorded yet and Perfy tries again about every minute."
        }
        ReasonCode::BrokerNotRunning => {
            "The Perfy broker service is not running: start it in Services (service \"PerfyBroker\")."
        }
        ReasonCode::DisabledByConfig => "It is turned off in config.toml.",
        ReasonCode::BuiltWithoutFeature => "This build of Perfy does not include it.",
        ReasonCode::OsBuildNotAllowed => "This Windows build is not one Perfy accepts for it.",
        ReasonCode::Hung => "It stopped responding; Perfy retries it.",
        ReasonCode::Panicked => "It failed unexpectedly; Perfy retries it.",
        // BC-2751, #150: the broker and the frame-timing supervisor keep restarting it every `crash_loop_retry` (10
        // minutes). "Failing": a helper that ends with an error, a vendor library's for example, has not crashed.
        ReasonCode::CrashLoop => "Its helper keeps failing; Perfy restarts it every 10 minutes.",
        ReasonCode::Contended => "Another tool held the hardware bus; Perfy retries it.",
        ReasonCode::Transient => "A read failed once; Perfy retries it.",
        ReasonCode::ExposedToNonAdmins => {
            "PawnIO is open to non-administrators: reinstall it without that option."
        }
        ReasonCode::PartRestarting => {
            "A part of the collector keeps failing; it is retried about every 20 minutes."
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

    /// Item 211: the Ryzen Master SDK's NotPresent (its folder not configured, which setup does on an AMD CPU only)
    /// says why instead of "the device is not present"; its other reasons keep their sentences.
    #[test]
    fn the_rmsdk_not_present_sentence_says_it_reads_amd_cpus_only() {
        let sentence = source_reason_sentence("rmsdk", ReasonCode::NotPresent);
        assert!(sentence.contains("AMD CPUs only"), "{sentence}");
        assert_eq!(
            source_reason_sentence("rmsdk", ReasonCode::DriverNotRunning),
            reason_sentence(ReasonCode::DriverNotRunning)
        );
        assert_eq!(
            source_reason_sentence("pawnio", ReasonCode::NotPresent),
            reason_sentence(ReasonCode::NotPresent)
        );
    }

    /// #181: the development console host without `--frame-target` lists `presentmon` as DisabledByConfig; the
    /// window says why, never "turned off in config.toml", which it is not.
    #[test]
    fn frame_timing_without_a_target_is_not_called_a_config_toml_setting() {
        let sentence = source_reason_sentence("presentmon", ReasonCode::DisabledByConfig);
        let phrase =
            crate::ui::pages::now::reason_phrase("presentmon", Some(ReasonCode::DisabledByConfig));
        assert!(
            sentence.contains("--frame-target") && phrase.contains("--frame-target"),
            "{sentence} / {phrase}"
        );
    }

    /// Bug class of `model::tests::labels_name_catalogue_metrics`: every source the catalogue can report has a
    /// name and the list of what it feeds.
    #[test]
    fn every_catalogue_source_has_a_name_and_feeds() {
        for m in perfy_model::metrics::METRICS {
            let known = lookup(m.source);
            assert!(
                !known.name.is_empty() && !known.feeds.is_empty(),
                "{}",
                m.source
            );
        }
        for s in SOURCES {
            assert!(
                perfy_model::metrics::METRICS
                    .iter()
                    .any(|m| m.source == s.id),
                "{} is not a catalogue source",
                s.id
            );
        }
    }

    /// D30: the host parts the collector reports by `exits::Cause::part` have names.
    #[test]
    fn the_collector_host_parts_have_names() {
        assert_eq!(display_name("host-runtime"), "Collector runtime");
        assert_eq!(display_name("host-store"), "Collector store");
    }

    #[test]
    fn unknown_sources_keep_their_id() {
        assert_eq!(display_name("adlx"), "AMD GPU (ADLX)");
        assert_eq!(display_name("future"), "future");
    }

    /// BC-2751, #150: a crash loop is retried every 10 minutes by the broker's supervisor
    /// (`Timings::crash_loop_retry`) and the frame-timing supervisor (`Limits::crash_loop_retry`); the sentence
    /// once said Perfy stopped restarting it, then "about once a minute" (the longest backoff before #150).
    #[test]
    fn the_crash_loop_sentence_says_perfy_keeps_restarting() {
        let text = reason_sentence(ReasonCode::CrashLoop);
        assert!(text.contains("restarts it every 10 minutes"), "{text}");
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
            let text = reason_sentence(r);
            assert!(
                text.ends_with('.') && text.starts_with(|c: char| c.is_ascii_uppercase()),
                "{text}"
            );
            assert!(!text.contains(&format!("{r:?}")), "{text}");
        }
    }

    /// The agent's merged GPU status details as the agent writes them (`perfy_agent::gpus::merge_status`,
    /// `perfy_agent::gpu::stamp_status`).
    const FROZEN: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values \
                          changed for 3 reads in a row; its values are not sent";
    const UNDATED: &str = "adlx: NotSupported: the driver does not advance the ADLX timestamp of GPU 1 while its \
                           values change; its values are sent without that check until the session reopens";

    /// Item 309: the window reads the vendors, the reasons and the GPU sample states from the agent's texts; this
    /// fails when the agent words them otherwise.
    #[test]
    fn the_agent_still_writes_the_gpu_sample_details() {
        let gpu = include_str!("../../../perfy-agent/src/gpu.rs");
        assert!(gpu.contains(&format!("\"{FROZEN_DETAIL}{{gpu}} is frozen")));
        assert!(gpu.contains(&format!("\"{UNDATED_DETAIL}{{gpu}} while")));
        let gpus = include_str!("../../../perfy-agent/src/gpus.rs");
        assert!(gpus.contains("format!(\"{n}: {r:?}: {d}\")"));
        let main = include_str!("../../../perfy-agent/src/main.rs");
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
    /// values still come), never with the reason's code name, and the GPU by the window's name instead of its
    /// position in ADLX's list; another vendor's part, or several parts, are headed by their vendor.
    #[test]
    fn the_gpu_reason_lines_say_what_happens() {
        let named = |n: u32| (n == 0).then(|| "AMD Radeon RX 9070".to_owned());
        let line = |id: &str, detail: &str| gpu_reason_line(id, detail, &named).expect("a line");
        assert_eq!(
            line("adlx", FROZEN),
            "The driver repeats the same sample of AMD Radeon RX 9070; Perfy waits for new values."
        );
        assert_eq!(
            line("adl", UNDATED),
            "The driver gives no sample time; Perfy shows the GPU's values without checking their age."
        );
        assert_eq!(
            line("nvml", FROZEN),
            "adlx: The driver repeats the same sample of AMD Radeon RX 9070; Perfy waits for new values."
        );
        assert_eq!(
            line("nvml", &format!("{FROZEN}; nvml: SignatureInvalid: signer")),
            "adlx: The driver repeats the same sample of AMD Radeon RX 9070; Perfy waits for new values. nvml: The \
             vendor component's signature is invalid or not the expected signer's (signer)."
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
        assert_eq!(gpu_reason_line("pawnio", FROZEN, &named), None);
        assert_eq!(
            gpu_reason_line("adlx", "no agent in the console session", &named),
            None
        );
    }

    /// Item 309: the collector gives the agent's one GPU status to `adlx`, `adl` and `nvml`; each source's share is
    /// its own vendor's part, else another vendor's.
    #[test]
    fn each_gpu_source_takes_its_own_vendors_part() {
        let both = format!("{FROZEN}; nvml: SignatureInvalid: signer");
        assert!(matches!(gpu_share("adl", &both), GpuShare::Own(p) if p.vendor == "adlx"));
        assert!(matches!(gpu_share("nvml", &both), GpuShare::Own(p) if p.vendor == "nvml"));
        assert!(
            matches!(gpu_share("nvml", FROZEN), GpuShare::OtherVendor(p) if p.vendor == "adlx")
        );
        assert_eq!(gpu_share("pawnio", FROZEN), GpuShare::NotMerged);
        assert_eq!(gpu_share("adlx", "signer"), GpuShare::NotMerged);
    }
}
