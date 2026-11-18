//! The stored label series of the gallery's last hour (item 282): the per-second record `timeline_hour` describes
//! (state, workload, reason, confidence, headroom, tags, and each resource's saturation score and role), added to the
//! catalogue and answered for any range, so that Bottlenecks' Explain draws its Saturation rows and the score lanes
//! their heat.

use crate::machine;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId};
use perfy_model::time::Timestamp;
use perfy_replay::scenario::scenarios;
use perfy_wire::ui::{CatalogEntry, Column, SeriesData, SeriesEnvelope, SeriesQuery, Tier};
use std::collections::{BTreeMap, BTreeSet};

/// The first id of the label series, above the machine's.
pub const ID0: u32 = 1_000_000;

const SYSTEM: [&str; 6] = [
    "label.state",
    "label.workload",
    "label.reason",
    "label.confidence",
    "label.headroom",
    "label.tags",
];

const KINDS: [&str; 9] = [
    "cpu_all", "cpu_1t", "mem", "commit", "mem_bw", "gpu", "vram", "disk", "net",
];

fn entity_of(kind: &str) -> Option<EntityKey> {
    match kind {
        "cpu_all" | "cpu_1t" => Some(EntityKey::cpu_package(0)),
        "mem" | "commit" | "mem_bw" => Some(EntityKey::memory()),
        "gpu" | "vram" => EntityKey::gpu(scenarios::GPU_ID).ok(),
        "disk" => EntityKey::disk("Samsung SSD 990 PRO 2TB", "0").ok(),
        _ => EntityKey::net(scenarios::NET_ID).ok(),
    }
}

/// The label series: the system series, then the score and role of each resource.
fn series() -> Vec<(SeriesId, SeriesDesc)> {
    let mut out: Vec<(String, EntityKey)> = SYSTEM
        .iter()
        .map(|m| ((*m).to_owned(), EntityKey::system()))
        .collect();
    for kind in KINDS {
        if let Some(e) = entity_of(kind) {
            out.push((format!("label.score.{kind}"), e.clone()));
            out.push((format!("label.role.{kind}"), e));
        }
    }
    out.into_iter()
        .enumerate()
        .filter_map(|(i, (m, e))| {
            let desc = perfy_model::metrics::desc(&m, e, "analytics").ok()?;
            Some((SeriesId(ID0 + u32::try_from(i).ok()?), desc))
        })
        .collect()
}

/// Whether `metric` is a label series answered from the hour.
fn answered(metric: &str) -> bool {
    SYSTEM.contains(&metric)
        || metric.starts_with("label.score.")
        || metric.starts_with("label.role.")
}

/// Adds to the machine's catalogue the label series of the hour it lacks, and returns the metric of every label
/// series answered from the hour by id: the added ones and the machine's own (the trace holds some of them, whose
/// recorded values are not those of the hour).
pub fn extend(catalogue: &mut Vec<CatalogEntry>) -> BTreeMap<SeriesId, String> {
    let key = |d: &SeriesDesc| {
        (
            d.key.metric.as_str().to_owned(),
            d.key.entity.as_str().to_owned(),
        )
    };
    let have: BTreeSet<(String, String)> = catalogue.iter().map(|e| key(&e.desc)).collect();
    catalogue.extend(
        series()
            .into_iter()
            .filter(|(_, d)| !have.contains(&key(d)))
            .map(|(id, desc)| CatalogEntry { id, desc }),
    );
    catalogue
        .iter()
        .filter(|e| answered(e.desc.key.metric.as_str()))
        .map(|e| (e.id, e.desc.key.metric.as_str().to_owned()))
        .collect()
}

/// One second's record: state, workload, reason, confidence, headroom and per resource (kind, score, role).
type Record = (
    f32,
    Option<f32>,
    Option<f32>,
    f32,
    Option<f32>,
    Vec<(&'static str, f32, f32)>,
);

/// The record of the second `s` into the hour, as `timeline_hour` labels it (codes: state 1 idle, 2 limited, 3 not
/// limited, 4 capped; roles 0 off, 1 on, 3 limiter); no tags.
fn record(s: i64) -> Record {
    // A slow wave, so that the score lanes are not flat.
    let w = ((s as f32) / 37.0).sin() * 0.04;
    let low = |v: f32| (v + w).clamp(0.0, 1.0);
    match s {
        300..420 => (
            3.0,
            Some(2.0),
            None,
            0.7,
            None,
            vec![
                ("cpu_all", low(0.2), 0.0),
                ("cpu_1t", low(0.35), 0.0),
                ("mem", 0.25, 0.0),
                ("gpu", low(0.45), 0.0),
                ("vram", 0.3, 0.0),
            ],
        ),
        420..2100 => (
            2.0,
            Some(2.0),
            Some(1.0),
            0.86,
            None,
            vec![
                ("cpu_all", low(0.21), 0.0),
                // On between the thresholds: at 0.4 or more whatever the wave (item 322, DEC-224).
                ("cpu_1t", low(0.48), 1.0),
                ("mem", 0.3, 0.0),
                ("commit", 0.1, 0.0),
                ("mem_bw", 0.0, 0.0),
                ("gpu", (0.97 + w / 2.0).min(1.0), 3.0),
                ("vram", low(0.85), 1.0),
                ("disk", low(0.06), 0.0),
                ("net", 0.01, 0.0),
            ],
        ),
        2100..2460 | 3300..3600 => (
            4.0,
            Some(2.0),
            Some(4.0),
            0.8,
            Some(0.45),
            vec![
                ("cpu_all", low(0.15), 0.0),
                ("cpu_1t", low(0.3), 0.0),
                ("mem", 0.3, 0.0),
                ("gpu", low(0.5), 0.0),
                ("vram", low(0.5), 0.0),
            ],
        ),
        2460..2580 => (
            2.0,
            Some(2.0),
            Some(1.0),
            0.6,
            None,
            vec![
                ("cpu_all", low(0.2), 0.0),
                ("cpu_1t", low(0.4), 0.0),
                ("mem", 0.4, 0.0),
                ("gpu", 0.9, 1.0),
                ("vram", 0.93, 3.0),
            ],
        ),
        2650..3300 => (
            2.0,
            Some(3.0),
            Some(1.0),
            0.8,
            None,
            vec![
                ("cpu_all", (0.98 + w / 2.0).min(1.0), 3.0),
                ("cpu_1t", low(0.35), 0.0),
                ("mem", low(0.45), 1.0),
                ("commit", 0.2, 0.0),
                ("gpu", 0.05, 0.0),
                ("vram", 0.1, 0.0),
                ("disk", low(0.3), 0.0),
            ],
        ),
        _ => (1.0, None, None, 0.75, None, Vec::new()),
    }
}

/// The value of `metric` in the second `s` into the hour.
fn value(metric: &str, s: i64) -> Option<f32> {
    let (state, workload, reason, confidence, headroom, resources) = record(s);
    match metric {
        "label.state" => Some(state),
        "label.workload" => workload,
        "label.reason" => reason,
        "label.confidence" => Some(confidence),
        "label.headroom" => headroom,
        "label.tags" => Some(0.0),
        m => {
            let (kind, role) = match (
                m.strip_prefix("label.score."),
                m.strip_prefix("label.role."),
            ) {
                (Some(k), _) => (k, false),
                (_, Some(k)) => (k, true),
                _ => return None,
            };
            let (_, score, r) = resources.iter().find(|(k, _, _)| *k == kind)?;
            Some(if role { *r } else { *score })
        }
    }
}

/// Whether a query asks label series answered from the hour only (`metrics`, from [`extend`]).
pub fn ours(query: &SeriesQuery, metrics: &BTreeMap<SeriesId, String>) -> bool {
    !query.ids.is_empty() && query.ids.iter().all(|id| metrics.contains_key(id))
}

/// The answer to a query of label series: each column the value at its middle second, nothing outside the hour.
pub fn answer(
    query: &SeriesQuery,
    metric_of: &BTreeMap<SeriesId, String>,
) -> (SeriesData, Vec<Vec<f32>>) {
    let start = machine::END_S - i64::from(machine::LIVE_S);
    let px = i64::from(query.px.max(1));
    let span = query.to.micros().saturating_sub(query.from.micros()).max(1);
    let metrics: Vec<Option<String>> = query
        .ids
        .iter()
        .map(|id| metric_of.get(id).cloned())
        .collect();
    let mut means = Vec::new();
    let envelopes = query
        .ids
        .iter()
        .zip(&metrics)
        .map(|(id, metric)| {
            let mut columns = Vec::new();
            for c in 0..px {
                let mid = query.from.micros() + span * (2 * c + 1) / (2 * px);
                let s = Timestamp::from_micros(mid).micros().div_euclid(1_000_000) - start;
                if !(0..i64::from(machine::LIVE_S)).contains(&s) {
                    continue;
                }
                if let Some(v) = metric.as_deref().and_then(|m| value(m, s)) {
                    columns.push(Column {
                        index: u16::try_from(c).unwrap_or(u16::MAX),
                        first: v,
                        min: v,
                        max: v,
                        last: v,
                    });
                }
            }
            means.push(columns.iter().map(|c| c.last).collect());
            SeriesEnvelope {
                id: *id,
                columns,
                gaps: Vec::new(),
            }
        })
        .collect();
    (
        SeriesData {
            tier: Tier::Raw,
            series: envelopes,
        },
        means,
    )
}
