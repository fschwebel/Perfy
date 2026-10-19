//! Display names of the collector's sources and what each feeds ("AMD GPU (ADLX) · adlx": "GPU temperatures, clocks,
//! fan, VRAM"), and one sentence per reason code, for Sensors & coverage (UIR-17) and later the reasons on Now.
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
pub const SOURCES: [SourceName; 21] = [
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
        ReasonCode::BrokerNotRunning => {
            "The Perfy broker service is not running: start it in Services (service \"PerfyBroker\")."
        }
        ReasonCode::DisabledByConfig => "It is turned off in config.toml.",
        ReasonCode::BuiltWithoutFeature => "This build of Perfy does not include it.",
        ReasonCode::OsBuildNotAllowed => "This Windows build is not one Perfy accepts for it.",
        ReasonCode::Hung => "It stopped responding; Perfy retries it.",
        ReasonCode::Panicked => "It failed unexpectedly; Perfy retries it.",
        ReasonCode::CrashLoop => "Its helper process keeps crashing; Perfy stopped restarting it.",
        ReasonCode::Contended => "Another tool held the hardware bus; Perfy retries it.",
        ReasonCode::Transient => "A read failed once; Perfy retries it.",
        ReasonCode::ExposedToNonAdmins => {
            "PawnIO is open to non-administrators: reinstall it without that option."
        }
        ReasonCode::PartRestarting => {
            "A part of the collector keeps failing; it is retried about every 20 minutes."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
