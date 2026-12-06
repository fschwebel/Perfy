//! The Readings section of the hardware report (compatibility.md §5, DEC-248 HRS-2): for each hardware sensor series,
//! its label as the window shows it, its last value with its unit, its lowest and highest value over the last 10
//! minutes and the number of samples. The values answer what a maintainer needs when a component reads wrongly or not
//! at all: which inputs arrive, and what they read.
//!
//! What may appear is decided by an allow-list of metric names ([`allowed`]), never by a deny-list: a metric the
//! list does not name is left out, so a series that a later version adds (a per-program, per-frame or per-session
//! series) cannot enter a report by being missing from a deny-list. The list holds sensors only (temperatures,
//! clocks, power, voltages, fans, the cooler, the battery's charge and the Wi-Fi signal); it holds no activity: no
//! per-program series (`proc.*`, `gpu.proc.*`), no frame, label, session or collector series, no disk or network
//! traffic and no load. [`render`] applies the list again to what it is given.
//!
//! The values come from two places, with the same meaning: the window's own 15-minute ring of every series
//! ([`from_model`]), and a `QuerySeries` over the UI pipe, as `perfy export` asks for series ([`from_pipe`]).

use super::hwreport::Md;
use crate::ui::model::{Model, SeriesInfo};
use perfy_model::identity::SeriesId;
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_wire::ui::{
    CatalogEntry, CatalogReply, InventorySnapshot, MAX_QUERY_IDS, Reply, Request, SeriesQuery,
};

/// The window the readings cover, in seconds.
pub const WINDOW_SECONDS: i64 = 600;
/// Most rows of the section: with its heading, sentences and table header the section stays under 400 lines.
pub const MAX_ROWS: usize = 380;
/// Longest escaped cell, bytes.
const MAX_CELL: usize = 256;

/// The metrics of the allow-list that are listed whole: a metric name, as the catalogue holds it.
const METRICS: [&str; 24] = [
    // CPU: Tctl, the limits of the power management (PPT, TDC, EDC and the temperature limit).
    "cpu.tctl",
    "cpu.ppt",
    "cpu.ppt.limit",
    "cpu.tdc",
    "cpu.tdc.limit",
    "cpu.edc",
    "cpu.edc.limit",
    "cpu.htc.limit",
    // GPU: clocks and the graphics card's own power, voltage and fan.
    "gpu.clock",
    "gpu.clock.memory",
    "gpu.voltage",
    // Memory modules and disks.
    "mem.dimm.temp",
    "disk.temp",
    // Battery: charge, energy, rate and the capacities, and whether the computer runs on mains power.
    "battery.charge",
    "battery.energy",
    "battery.rate",
    "battery.capacity.full",
    "battery.capacity.design",
    "power.ac",
    // The Wi-Fi signal.
    "net.wifi.rssi",
    // The board's temperatures, voltages and fans, and the ACPI thermal zones.
    "board.temp",
    "board.temp.zone",
    "board.voltage",
    "board.fan.speed",
];

/// The prefixes of the allow-list (a metric that is the prefix itself or starts with it and a dot): the CPU's
/// temperatures, clocks, power and voltages, the graphics card's temperatures, power and fan, the board's fan duty,
/// and every series of the cooler.
const PREFIXES: [&str; 9] = [
    "cpu.temp",
    "cpu.freq",
    "cpu.power",
    "cpu.voltage",
    "gpu.temp",
    "gpu.power",
    "gpu.fan",
    "board.fan.duty",
    "cooler",
];

/// Whether `metric` is under `prefix` (equal to it, or continuing it after a dot).
fn under(metric: &str, prefix: &str) -> bool {
    metric == prefix
        || metric
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// Whether the report lists series of `metric` (the allow-list of the module documentation).
pub fn allowed(metric: &str) -> bool {
    METRICS.contains(&metric) || PREFIXES.iter().any(|p| under(metric, p))
}

/// The order of a metric's group in the section: CPU, graphics card, board, memory, cooler, disks, battery, network.
fn group(metric: &str) -> u8 {
    match metric.split('.').next().unwrap_or_default() {
        "cpu" => 0,
        "gpu" => 1,
        "board" => 2,
        "mem" => 3,
        "cooler" => 4,
        "disk" => 5,
        "battery" | "power" => 6,
        _ => 7,
    }
}

/// The values of one series over the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    /// The last value in the window; not finite when the source gave an invalid one.
    pub last: f64,
    pub min: f64,
    pub max: f64,
    pub samples: u64,
}

/// One hardware series with its labels as the window shows them and its values; `stats` is `None` when the series
/// gave no sample in the window.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesReading {
    pub metric: String,
    pub source: String,
    pub unit: Unit,
    /// The entity's label (`CPU package 0`, `Board temp4 (CPU)`), as `ui::model` writes it.
    pub entity_label: String,
    /// The metric's label (`Temperature`, `Tctl, Ryzen Master SDK`).
    pub metric_label: String,
    /// The entity key has the depth of a core or a thread (`cpu/pkg0/ccd0/core3`): listed after the others.
    pub per_core: bool,
    pub stats: Option<Stats>,
}

impl SeriesReading {
    /// The series `info`, when [`allowed`], with `stats`. `adapters` is the model's order of the network adapters
    /// (`Model::adapter_order`): an adapter is `Network adapter N` here, never the name the window may show for it
    /// (its alias, the user's own text).
    pub fn of(
        info: &SeriesInfo,
        adapters: &[String],
        stats: Option<Stats>,
    ) -> Option<SeriesReading> {
        let metric = info.metric();
        if !allowed(metric) {
            return None;
        }
        let entity = info.desc.key.entity.as_str();
        let per_core = entity.starts_with("cpu/") && entity.split('/').count() >= 4;
        Some(SeriesReading {
            metric: metric.to_owned(),
            source: info.desc.key.source.as_str().to_owned(),
            unit: info.desc.unit,
            entity_label: if entity.starts_with("net/") {
                let at = adapters.iter().position(|a| a == entity);
                at.map_or_else(
                    || "Network adapter".to_owned(),
                    |i| format!("Network adapter {}", i.saturating_add(1)),
                )
            } else {
                info.entity_label.clone()
            },
            metric_label: info.metric_label.clone(),
            per_core,
            stats,
        })
    }
}

/// The readings of the window's own model: the valid samples of each allowed series in its 15-minute ring that lie
/// in the last [`WINDOW_SECONDS`] before `now`. `last` is the value of the series' latest tick when that tick is in
/// the window (not finite when the source gave none), else the latest valid one.
pub fn from_model(model: &Model, now: Timestamp) -> Vec<SeriesReading> {
    let from = now
        .micros()
        .saturating_sub(WINDOW_SECONDS.saturating_mul(1_000_000));
    model
        .series
        .values()
        .filter(|info| allowed(info.metric()))
        .filter_map(|info| {
            let live = model.live.get(&info.id);
            let valid: Vec<f64> = live
                .map(|l| {
                    l.ring
                        .iter()
                        .filter(|(t, v)| *t > from && *t <= now.micros() && v.is_finite())
                        .map(|(_, v)| *v)
                        .collect()
                })
                .unwrap_or_default();
            let invalid_last = live
                .and_then(|l| l.last.as_ref())
                .is_some_and(|(t, v, _)| t.micros() >= from && v.is_none_or(|v| !v.is_finite()));
            let stats = stats_of(&valid, invalid_last);
            SeriesReading::of(info, model.adapter_order(), stats)
        })
        .collect()
}

/// The statistics of `valid` samples in time order (`invalid_last`: the latest tick gave no valid value); `None`
/// without a sample.
fn stats_of(valid: &[f64], invalid_last: bool) -> Option<Stats> {
    let last = if invalid_last {
        f64::NAN
    } else {
        *valid.last()?
    };
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for v in valid {
        min = min.min(*v);
        max = max.max(*v);
    }
    Some(Stats {
        last,
        min,
        max,
        samples: valid.len() as u64,
    })
}

/// The readings of the allowed series of `catalog`, asked over the pipe through `ask` (as `perfy export` asks): one
/// `QuerySeries` of one column per second for the [`WINDOW_SECONDS`] before `now`, at most [`MAX_QUERY_IDS`] series
/// each. The labels are the window's: the catalogue and the inventory go through the window's own model. An error
/// is the reason that a reply was not read; no value is guessed then.
pub fn from_pipe(
    ask: &mut dyn FnMut(Request) -> Result<Reply, String>,
    catalog: &[CatalogEntry],
    inventory: Option<&InventorySnapshot>,
    now: Timestamp,
) -> Result<Vec<SeriesReading>, String> {
    let mut model = Model::default();
    if let Some(snapshot) = inventory {
        model.apply(crate::ui::source::Event::Inventory(Some(snapshot.clone())));
    }
    model.apply(crate::ui::source::Event::Catalog(CatalogReply::Full {
        epoch: 0,
        series: catalog.to_vec(),
    }));
    let wanted: Vec<&SeriesInfo> = model
        .series
        .values()
        .filter(|info| allowed(info.metric()))
        .collect();
    let to = Timestamp::from_secs(now.micros().div_euclid(1_000_000));
    let from = Timestamp::from_secs(to.micros().div_euclid(1_000_000) - WINDOW_SECONDS);
    let mut stats: std::collections::BTreeMap<SeriesId, Stats> = std::collections::BTreeMap::new();
    for group in wanted.chunks(MAX_QUERY_IDS) {
        let query = SeriesQuery {
            ids: group.iter().map(|i| i.id).collect(),
            from,
            to,
            px: u16::try_from(WINDOW_SECONDS).map_err(|_| "window too long".to_owned())?,
        };
        let data = match ask(Request::QuerySeries(query))? {
            Reply::SeriesData(d) => d,
            _ => {
                return Err(
                    "the service sent an unexpected reply to the readings request".to_owned(),
                );
            }
        };
        for envelope in &data.series {
            if !group.iter().any(|i| i.id == envelope.id) {
                return Err("the service named a series that was not asked for".to_owned());
            }
            let columns = &envelope.columns;
            let (Some(last), true) = (columns.last(), !columns.is_empty()) else {
                continue;
            };
            let min = columns
                .iter()
                .map(|c| f64::from(c.min))
                .fold(f64::INFINITY, f64::min);
            let max = columns
                .iter()
                .map(|c| f64::from(c.max))
                .fold(f64::NEG_INFINITY, f64::max);
            stats.insert(
                envelope.id,
                Stats {
                    last: f64::from(last.last),
                    min,
                    max,
                    samples: columns.len() as u64,
                },
            );
        }
    }
    Ok(wanted
        .into_iter()
        .filter_map(|info| {
            SeriesReading::of(info, model.adapter_order(), stats.get(&info.id).copied())
        })
        .collect())
}

/// A value as the window writes it (`FormatProfile::quantity`), in the invariant form of a report: a decimal point,
/// no digit grouping, ordinary spaces and a hyphen-minus. "invalid" when it is not finite.
pub fn value_text(unit: Unit, metric: &str, v: f64) -> String {
    if !v.is_finite() {
        return "invalid".to_owned();
    }
    let profile = crate::ui::format::FormatProfile {
        decimal: ".".to_owned(),
        group: String::new(),
        date_pattern: "yyyy-MM-dd".to_owned(),
        time_pattern: "HH:mm:ss".to_owned(),
        zone: crate::ui::tz::TimeZone::utc(),
    };
    profile
        .quantity(unit, metric, v)
        .replace(['\u{a0}', '\u{202f}', '\u{2009}'], " ")
        .replace('\u{2212}', "-")
}

/// The order of the rows: the sensors of the computer first, then those of each core and thread, by group, metric
/// and label.
fn order(a: &SeriesReading, b: &SeriesReading) -> std::cmp::Ordering {
    (
        a.per_core,
        group(&a.metric),
        &a.metric,
        &a.entity_label,
        &a.source,
    )
        .cmp(&(
            b.per_core,
            group(&b.metric),
            &b.metric,
            &b.entity_label,
            &b.source,
        ))
}

/// The lines of the section after its heading. `readings` is the series or why they were not read; a series that is
/// not [`allowed`] is left out whatever it holds.
pub fn render(readings: Result<&[SeriesReading], &str>, md: Md<'_>) -> Vec<String> {
    let series = match readings {
        Err(why) => return vec![format!("Not read: {}.", md.text(why))],
        Ok(series) => series,
    };
    let mut rows: Vec<&SeriesReading> = series.iter().filter(|s| allowed(&s.metric)).collect();
    if rows.is_empty() {
        return vec!["No hardware sensor series in the service's catalogue.".to_owned()];
    }
    rows.sort_by(|a, b| order(a, b));
    let mut out = vec![
        "The hardware sensors' readings over the last 10 minutes, as the window shows them: the last value, the \
         lowest and the highest, and the number of samples. Only sensors are listed: no program, frame, load or \
         traffic series."
            .to_owned(),
        String::new(),
        "| Series | Metric | Source | Last | Min | Max | Samples |".to_owned(),
        "|---|---|---|---|---|---|---|".to_owned(),
    ];
    let cell = |text: &str| sanitize::markdown(text, MAX_CELL);
    for s in rows.iter().take(MAX_ROWS) {
        // Each part is redacted on its own: joined first, a part that ends in an identifier would be followed by the
        // ": " that joins it (R431-F04).
        let label = format!(
            "{}: {}",
            md.bounded(&s.entity_label, MAX_CELL),
            md.bounded(&s.metric_label, MAX_CELL)
        );
        let values = match &s.stats {
            Some(st) => [st.last, st.min, st.max]
                .map(|v| cell(&value_text(s.unit, &s.metric, v)))
                .join(" | "),
            None => "no sample | - | -".to_owned(),
        };
        out.push(format!(
            "| {label} | {} | {} | {values} | {} |",
            cell(&s.metric),
            cell(&s.source),
            s.stats.as_ref().map_or(0, |st| st.samples)
        ));
    }
    let cut = rows.len().saturating_sub(MAX_ROWS);
    if cut > 0 {
        out.push(String::new());
        out.push(format!(
            "{cut} more series {} not listed: the section stops at {MAX_ROWS} rows, the sensors of single \
             cores and threads last.",
            if cut == 1 { "is" } else { "are" }
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allow_list_names_sensors_and_no_activity() {
        for metric in [
            "cpu.tctl",
            "cpu.temp.ccd",
            "cpu.temp.package",
            "cpu.freq.actual",
            "cpu.power.package",
            "cpu.voltage.core",
            "cpu.ppt",
            "cpu.ppt.limit",
            "cpu.tdc.limit",
            "cpu.edc",
            "gpu.temp",
            "gpu.temp.hotspot",
            "gpu.clock",
            "gpu.clock.memory",
            "gpu.power.board",
            "gpu.fan.speed",
            "gpu.voltage",
            "board.temp",
            "board.temp.zone",
            "board.voltage",
            "board.fan.speed",
            "board.fan.duty",
            "mem.dimm.temp",
            "cooler.temp.coolant",
            "cooler.pump.speed",
            "disk.temp",
            "battery.charge",
            "battery.capacity.design",
            "power.ac",
            "net.wifi.rssi",
        ] {
            assert!(allowed(metric), "{metric}");
        }
        for metric in [
            "cpu.busy",
            "cpu.performance",
            "cpu.throttle",
            "cpu.context_switches",
            "cpu.energy.package",
            "gpu.util.3d",
            "gpu.vram.used",
            "gpu.clock.reasons",
            "gpu.proc.first.pid",
            "gpu.proc.first.local",
            "proc.count",
            "proc.handles",
            "frame.fps",
            "frame.pid",
            "frame.time.p99",
            "label.state",
            "label.workload",
            "label.tags",
            "session.game_mode",
            "session.interactive",
            "self.cpu.time",
            "agent.cpu.time",
            "disk.busy",
            "disk.read.bytes",
            "disk.write.latency",
            "disk.free",
            "net.rx",
            "net.tx",
            "net.link.rx",
            "mem.used",
            "battery.cycles",
            "power.saver",
            "power.effective_mode",
            "cpu.tempx",
            "cooler",
            "coolerx.temp",
            "",
        ] {
            // `cooler` alone is the prefix itself: allowed; the rest are not.
            assert_eq!(allowed(metric), metric == "cooler", "{metric}");
        }
    }

    #[test]
    fn a_value_reads_as_the_window_writes_it_in_an_invariant_form() {
        assert_eq!(value_text(Unit::Celsius, "board.temp", 45.26), "45.3 °C");
        assert_eq!(value_text(Unit::Watt, "cpu.power.package", 12.0), "12.0 W");
        assert_eq!(value_text(Unit::Celsius, "board.temp", -3.5), "-3.5 °C");
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(value_text(Unit::Celsius, "board.temp", v), "invalid");
        }
        // Huge and tiny values do not panic and keep no digit grouping or no-break space.
        for v in [1e300, -1e300, 1e-300, f64::MAX, f64::MIN_POSITIVE] {
            let text = value_text(Unit::Watt, "cpu.power.package", v);
            assert!(
                !text.contains(['\u{a0}', '\u{202f}', '\u{2212}', ',']),
                "{text:?}"
            );
        }
    }

    #[test]
    fn statistics_of_valid_samples() {
        let s = stats_of(&[40.0, 45.5, 41.0], false).expect("stats");
        assert_eq!((s.last, s.min, s.max, s.samples), (41.0, 40.0, 45.5, 3));
        let s = stats_of(&[40.0, 45.5], true).expect("stats");
        assert!(s.last.is_nan());
        assert_eq!((s.min, s.max, s.samples), (40.0, 45.5, 2));
        assert_eq!(stats_of(&[], false), None);
    }

    fn catalogue_entry(id: u32, metric: &str, entity: &str, source: &str) -> CatalogEntry {
        CatalogEntry {
            id: SeriesId(id),
            desc: perfy_model::metrics::desc(
                metric,
                perfy_model::identity::EntityKey::parse(entity).expect("entity key"),
                source,
            )
            .expect("catalogued"),
        }
    }

    /// The window's own model: the last 10 minutes of its 15-minute ring, one valid sample a second; the adapter is
    /// "Network adapter 1" although the inventory gives it an alias, a series that is not a sensor is not listed, and a
    /// series that gave nothing is listed without values.
    #[test]
    fn the_window_s_readings_come_from_its_ring_and_name_no_alias() {
        use crate::ui::source::Event;
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        let guid = "net/{12345678-9abc-def0-1234-56789abcdef0}";
        let mut model = Model::default();
        model.apply(Event::Inventory(Some(InventorySnapshot {
            taken_at: Timestamp::from_secs(1),
            items: [
                ("net.0.entity", guid),
                ("net.0.alias", "Marie Curie VPN"),
                ("net.count", "1"),
            ]
            .iter()
            .map(|(k, v)| perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
        })));
        model.apply(Event::Catalog(CatalogReply::Full {
            epoch: 1,
            series: vec![
                catalogue_entry(1, "cpu.tctl", "cpu/pkg0", "pawnio"),
                catalogue_entry(2, "proc.count", "sys", "nt-proc"),
                catalogue_entry(3, "net.wifi.rssi", guid, "wlan"),
                catalogue_entry(4, "disk.temp", "disk/WD_BLACK%20SN850X/0001", "nvme"),
            ],
        }));
        // 900 seconds, one tick a second; the Tctl climbs from 40 by one a second and the Wi-Fi signal is steady.
        let t0 = 1_800_000_000i64;
        for second in 0..900i64 {
            let sample = |value: f64| Sample {
                value: Some(value),
                flags: SampleFlags::NONE,
            };
            model.apply(Event::Frame(GroupFrame {
                group: GroupId(0),
                tick: Timestamp::from_secs(t0 + second),
                samples: vec![
                    (SeriesId(1), sample(40.0 + second as f64)),
                    (SeriesId(2), sample(311.0)),
                    (SeriesId(3), sample(-58.0)),
                ],
            }));
        }
        let now = Timestamp::from_secs(t0 + 899);
        let readings = from_model(&model, now);
        let find = |metric: &str| {
            readings
                .iter()
                .find(|r| r.metric == metric)
                .unwrap_or_else(|| panic!("{metric}: {readings:?}"))
        };
        assert!(readings.iter().all(|r| allowed(&r.metric)), "{readings:?}");
        assert!(readings.iter().all(|r| r.metric != "proc.count"));
        // The window is the 600 seconds ending at the latest tick: 300 to 899 seconds in.
        let tctl = find("cpu.tctl").stats.expect("stats");
        assert_eq!(
            (tctl.last, tctl.min, tctl.max, tctl.samples),
            (939.0, 340.0, 939.0, 600)
        );
        let wifi = find("net.wifi.rssi");
        assert_eq!(wifi.entity_label, "Network adapter 1");
        assert!(!format!("{readings:?}").contains("Curie"), "{readings:?}");
        assert_eq!(find("disk.temp").stats, None);
        // A value the source could not give at the latest tick: the last reads as not a number, the rest stays.
        model.apply(Event::Frame(GroupFrame {
            group: GroupId(0),
            tick: Timestamp::from_secs(t0 + 900),
            samples: vec![(
                SeriesId(1),
                Sample {
                    value: None,
                    flags: SampleFlags::NONE,
                },
            )],
        }));
        let readings = from_model(&model, Timestamp::from_secs(t0 + 900));
        let tctl = readings
            .iter()
            .find(|r| r.metric == "cpu.tctl")
            .and_then(|r| r.stats)
            .expect("stats");
        assert!(tctl.last.is_nan());
        assert_eq!(value_text(Unit::Celsius, "cpu.tctl", tctl.last), "invalid");
        assert!(tctl.min.is_finite() && tctl.max.is_finite());
        // A model without a catalogue has no readings.
        assert!(from_model(&Model::default(), now).is_empty());
    }

    /// R431-F03: the metrics of the catalogue that the allow-list admits, pinned. A metric added later under one of
    /// the prefixes enters a public report without a change of the list; this test fails until the new metric is
    /// reviewed (a hardware sensor, no per-program, per-session or per-frame value) and added here.
    #[test]
    fn the_admitted_catalogue_metrics_are_pinned() {
        const REVIEWED: &[&str] = &[
            "battery.capacity.design",
            "battery.capacity.full",
            "battery.charge",
            "battery.energy",
            "battery.rate",
            "board.fan.duty",
            "board.fan.speed",
            "board.temp",
            "board.temp.zone",
            "board.voltage",
            "cooler.fan.duty",
            "cooler.fan.speed",
            "cooler.pump.duty",
            "cooler.pump.speed",
            "cooler.temp.coolant",
            "cpu.edc",
            "cpu.edc.limit",
            "cpu.freq.actual",
            "cpu.freq.effective",
            "cpu.htc.limit",
            "cpu.power.core",
            "cpu.power.cores",
            "cpu.power.dram",
            "cpu.power.graphics",
            "cpu.power.noncore",
            "cpu.power.package",
            "cpu.ppt",
            "cpu.ppt.limit",
            "cpu.tctl",
            "cpu.tdc",
            "cpu.tdc.limit",
            "cpu.temp.ccd",
            "cpu.temp.core",
            "cpu.temp.limit",
            "cpu.temp.package",
            "cpu.voltage.core",
            "cpu.voltage.soc",
            "disk.temp",
            "gpu.clock",
            "gpu.clock.memory",
            "gpu.fan.duty",
            "gpu.fan.speed",
            "gpu.power.board",
            "gpu.power.limit",
            "gpu.temp",
            "gpu.temp.hotspot",
            "gpu.temp.hotspot.limit",
            "gpu.temp.memory",
            "gpu.voltage",
            "mem.dimm.temp",
            "net.wifi.rssi",
            "power.ac",
        ];
        let got: Vec<&str> = perfy_model::metrics::METRICS
            .iter()
            .map(|m| m.metric)
            .filter(|m| allowed(m))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(got, REVIEWED, "review the new metric, then pin it");
    }
}
