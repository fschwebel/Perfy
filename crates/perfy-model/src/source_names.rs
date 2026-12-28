//! The display names of Perfy's sources and what each feeds ("AMD GPU (ADLX) · adlx": "GPU temperatures, clocks,
//! power, fan and VRAM"): the one table of the names a text gives a source. The window's About, Sources table and
//! Components show its rows (`perfy` `ui::source_names` re-exports it), and Explain's missing-source lines, which the
//! collector writes, name each source by its row (`perfy_analyze::signals::Source::name`, item 546), so that a line
//! that sends its reader to About, Sources names a row the reader finds there.
//!
//! The table lives here because this crate is the one both sides depend on: the collector links `perfy-analyze`,
//! which depends on this crate only, and never the window's crate (eframe and egui would enter the collector,
//! AGENTS.md section 7); and the rows' ids are the source names of the catalogue ([`crate::metrics::METRICS`]).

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

/// Every source of the metric catalogue ([`crate::metrics::METRICS`]), in the order of the catalogue.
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

/// Sources that store events rather than catalogue series, so no metric names them (item 409: the collector's
/// System-log reader, sensors.md), named the same way.
pub const EVENT_SOURCES: [SourceName; 1] = [s(
    "eventlog",
    "Windows System log",
    "Stop errors, unexpected restarts, graphics driver resets and hardware errors",
)];

/// The parts of the collector host that report a status of their own while the host runs without them (R28-F02;
/// `perfy-collector` `exits::Cause::part`, D30): not catalogue sources, but named the same way.
pub const HOST_PARTS: [SourceName; 2] = [
    s(
        "host-runtime",
        "Collector runtime",
        "Every sampled sensor: while this part is down, Perfy reads no sensor",
    ),
    s(
        "host-store",
        "Collector store",
        "Measurements: while this part is down, Perfy saves no reading",
    ),
];

/// The status detail of the hardware sensors service's sources (`rmsdk`, `pawnio`) on a console host started
/// without `--broker-pipe`, which lists both as `Unavailable{DisabledByConfig}` with this detail (item 619, as #181
/// lists PresentMon without `--frame-target`). The window words that state from this detail, since the service
/// reports the same reason when `config.toml` turns a source off.
pub const BROKER_NOT_CONNECTED: &str = "this console host reads the hardware sensors service only when started with --broker-pipe <name>";

/// The start of the status detail of the hardware sensors service's sources when the service's query of the service
/// manager failed (`Unavailable{BrokerNotRunning}`, then ": " and Windows' error; item 619): the service does not
/// know whether the hardware sensors service is installed, so it lists both sources instead of leaving them out,
/// which the window reads as not installed.
pub const BROKER_NOT_QUERIED: &str = "the hardware sensors service could not be queried";

/// The display name and feeds of `id`; an unknown source (an older or newer collector) keeps its id.
pub fn lookup(id: &str) -> SourceName {
    SOURCES
        .iter()
        .chain(EVENT_SOURCES.iter())
        .chain(HOST_PARTS.iter())
        .copied()
        .find(|s| s.id == id)
        .unwrap_or(SourceName {
            id: "",
            name: "",
            feeds: "",
        })
}

/// "AMD GPU (ADLX)", or the id itself for a source this build does not know.
pub fn display_name(id: &str) -> String {
    let known = lookup(id);
    if known.name.is_empty() {
        id.to_owned()
    } else {
        known.name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bug class of `model::tests::labels_name_catalogue_metrics`: every source the catalogue can report has a
    /// name and the list of what it feeds.
    #[test]
    fn every_catalogue_source_has_a_name_and_feeds() {
        for m in crate::metrics::METRICS {
            let known = lookup(m.source);
            assert!(
                !known.name.is_empty() && !known.feeds.is_empty(),
                "{}",
                m.source
            );
        }
        for s in SOURCES {
            assert!(
                crate::metrics::METRICS.iter().any(|m| m.source == s.id),
                "{} is not a catalogue source",
                s.id
            );
        }
    }

    /// Item 546 (BC-3459): a text names a source by its row, so each row has an id and a name of its own: a name two
    /// rows shared would send the reader to either.
    #[test]
    fn each_row_has_its_own_id_and_name() {
        let rows: Vec<SourceName> = SOURCES
            .iter()
            .chain(EVENT_SOURCES.iter())
            .chain(HOST_PARTS.iter())
            .copied()
            .collect();
        let ids: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.id).collect();
        let names: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.name).collect();
        assert_eq!((ids.len(), names.len()), (rows.len(), rows.len()));
    }

    /// D30: the host parts the collector reports by `exits::Cause::part` have names.
    #[test]
    fn the_collector_host_parts_have_names() {
        assert_eq!(display_name("host-runtime"), "Collector runtime");
        assert_eq!(display_name("host-store"), "Collector store");
    }

    /// Item 409: the System-log reader is named, not shown by its id.
    #[test]
    fn the_system_log_source_has_a_name() {
        assert_eq!(display_name("eventlog"), "Windows System log");
    }

    #[test]
    fn unknown_sources_keep_their_id() {
        assert_eq!(display_name("adlx"), "AMD GPU (ADLX)");
        assert_eq!(display_name("future"), "future");
    }
}
