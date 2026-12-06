//! What History charts by default (UIR-21): one source per quantity. Where several sources of one quantity of
//! [`sources::QUANTITIES`] are on one entity (Tctl from the Ryzen Master SDK and from PawnIO, the GPU's temperature,
//! load and VRAM from ADLX and from PDH or D3DKMT), a default chart takes the one Now shows (`sources::resolve`: the
//! first fresh source in preference order) and leaves the others out (UIR-D11 in DEC-112).
//!
//! A chart of PPT, TDC, EDC or Tctl also queries the limit of the same entity (the PPT, TDC and EDC limits, and the
//! HTC limit for Tctl) and draws it as a dashed neutral line (UIR-22, `chart::styles`), whether the chart is a
//! default one or added from the picker.

use crate::ui::model::{Model, SeriesInfo};
use crate::ui::sources;
use perfy_model::identity::SeriesId;

/// The default charts: title and metrics, one chart per group (one unit per chart); a group without series is
/// skipped (UIR-30 titles).
pub const DEFAULT_CHARTS: [(&str, &[&str]); 8] = [
    // The CPU chart of UIR-13 (`cpu`): Load of the package, CCDs and logical processors, and the busiest thread.
    ("CPU load", &["cpu.busy", "cpu.thread.max_busy"]),
    (
        "CPU temperatures",
        &["cpu.tctl", "cpu.temp.ccd", "cpu.temp.package"],
    ),
    // DEC-202: the ACPI thermal zones, only while no CPU temperature is collected (`views::charts`).
    ("Thermal zones", &[crate::ui::model::THERMAL_ZONE]),
    (
        "GPU temperatures",
        &["gpu.temp", "gpu.temp.hotspot", "gpu.temp.memory"],
    ),
    ("Frame rate", &["frame.fps"]),
    ("Memory", &["mem.used", "mem.commit"]),
    ("Disk throughput", &["disk.read.bytes", "disk.write.bytes"]),
    ("Network", &["net.rx", "net.tx"]),
];

/// The value metrics whose chart draws a limit, with the limit's metric (UIR-22); a value may have several.
pub const LIMITS: [(&str, &str); 7] = [
    ("cpu.ppt", "cpu.ppt.limit"),
    ("cpu.tdc", "cpu.tdc.limit"),
    ("cpu.edc", "cpu.edc.limit"),
    ("cpu.tctl", "cpu.htc.limit"),
    // CP2-11 G5: Intel's package temperature with TjMax.
    ("cpu.temp.package", "cpu.temp.limit"),
    // Item 459: Intel's package power with PL1 and PL2.
    ("cpu.power.package", "cpu.pl1.limit"),
    ("cpu.power.package", "cpu.pl2.limit"),
];

/// Whether `metric` is a limit drawn with its value ([`LIMITS`]).
pub fn is_limit(metric: &str) -> bool {
    LIMITS.iter().any(|(_, l)| *l == metric)
}

/// `ids` without the sources that `sources::resolve` does not show: per entity, one source per quantity.
pub fn preferred(model: &Model, ids: &[SeriesId]) -> Vec<SeriesId> {
    let infos: Vec<&SeriesInfo> = ids.iter().filter_map(|id| model.series.get(id)).collect();
    let mut left_out: Vec<SeriesId> = Vec::new();
    let mut entities: Vec<&str> = infos.iter().map(|i| i.desc.key.entity.as_str()).collect();
    entities.sort_unstable();
    entities.dedup();
    for entity in entities {
        let of_entity: Vec<&SeriesInfo> = infos
            .iter()
            .copied()
            .filter(|i| i.desc.key.entity.as_str() == entity)
            .collect();
        for r in sources::resolve(model, &of_entity) {
            left_out.extend(r.others.iter().map(|o| o.id));
        }
    }
    ids.iter()
        .copied()
        .filter(|id| !left_out.contains(id))
        .collect()
}

/// `ids` and, after them, the limit series of their PPT, TDC, EDC, Tctl, package temperature and package power
/// series on the same entity ([`LIMITS`], every limit of a value), each once.
pub fn with_limits(model: &Model, ids: &[SeriesId]) -> Vec<SeriesId> {
    let mut out = ids.to_vec();
    for id in ids {
        let Some(info) = model.series.get(id) else {
            continue;
        };
        for (_, limit) in LIMITS.iter().filter(|(v, _)| *v == info.metric()) {
            let found = model.series.values().find(|s| {
                s.metric() == *limit && s.desc.key.entity.as_str() == info.desc.key.entity.as_str()
            });
            if let Some(l) = found
                && !out.contains(&l.id)
            {
                out.push(l.id);
            }
        }
    }
    out
}

/// `ids` and, after them, the other sources of their quantities on the same entity ("Show all sources", UIR-21).
pub fn all_sources(model: &Model, ids: &[SeriesId]) -> Vec<SeriesId> {
    let mut out = ids.to_vec();
    for id in ids {
        let Some(info) = model.series.get(id) else {
            continue;
        };
        let Some((q, _)) = sources::quantity_of(info.metric(), info.desc.key.source.as_str())
        else {
            continue;
        };
        for (metric, source) in q.candidates {
            let other = model.series.values().find(|s| {
                s.metric() == *metric
                    && s.desc.key.source.as_str() == *source
                    && s.desc.key.entity.as_str() == info.desc.key.entity.as_str()
            });
            if let Some(o) = other
                && !out.contains(&o.id)
            {
                out.push(o.id);
            }
        }
    }
    out
}
