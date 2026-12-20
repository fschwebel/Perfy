//! The label rollups as computed before item 507, kept unchanged for the differential tests: a per-second map of
//! every `label.*` series read in full ([`read_seconds`]), then a map of buckets ([`compute`]), and the day loop of
//! [`load`]. The shipped implementation (`label_rollup.rs`) must give the same rollups.

use crate::catalogue;
use crate::jobs::{JobError, mark};
use crate::label_rollup::{
    Combo, LABEL_ROLLUP_KEY, LabelBucket, LabelRead, LabelRollup, LabelSecond, OVERLAPS, Overlap,
    decode,
};
use crate::open_block::OpenBlock;
use crate::quarantine::CorruptRow;
use crate::reader::read_series;
use crate::rollup::{DAY_US, Level, day_start};
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};

/// Confidence sums are kept in units of 0.001 (the resolution of `label.confidence`).
const CONFIDENCE_PER_ONE: f64 = 1000.0;

/// A valid code of a value (0-255, whole).
fn code(v: Option<f64>) -> Option<u8> {
    v.filter(|x| x.is_finite() && x.fract() == 0.0 && (0.0..=255.0).contains(x))
        .map(|x| x as u8)
}

/// Per-second records of a range, the resources they name, and the corrupt sealed rows met.
pub struct Seconds {
    pub seconds: Vec<(Timestamp, LabelSecond)>,
    pub resources: Vec<(String, String)>,
    pub corrupt: Vec<CorruptRow>,
}

/// The per-second records of `[from, to)` from the label series, and the resources they name.
pub fn read_seconds(
    conn: &Connection,
    block: Option<&OpenBlock>,
    from: Timestamp,
    to: Timestamp,
) -> Result<Seconds, JobError> {
    let entries = catalogue::load(conn).map_err(JobError::Catalogue)?;
    let label: Vec<_> = entries
        .iter()
        .filter(|e| e.metric.starts_with("label."))
        .collect();
    let resources: Vec<(String, String)> = label
        .iter()
        .filter_map(|e| {
            Some((
                e.metric.strip_prefix("label.role.")?.to_owned(),
                e.entity.clone(),
            ))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut seconds: BTreeMap<i64, LabelSecond> = BTreeMap::new();
    let mut corrupt = Vec::new();
    for e in label {
        let read = read_series(conn, block, e.id, from, to)?;
        corrupt.extend(read.corrupt);
        let role_of = e
            .metric
            .strip_prefix("label.role.")
            .and_then(|s| resources.iter().position(|r| r.0 == s && r.1 == e.entity));
        for p in read.points {
            let Some(v) = p.value else { continue };
            let s = seconds.entry(p.ts.micros()).or_default();
            match e.metric.as_str() {
                "label.state" => s.state = code(Some(v)),
                "label.workload" => s.workload = code(Some(v)),
                "label.confidence" => {
                    s.confidence = (v.is_finite() && v >= 0.0)
                        .then(|| (v * CONFIDENCE_PER_ONE).round() as u64);
                }
                "label.tags" => {
                    s.tags = if v.is_finite() && v >= 0.0 && v < 2f64.powi(63) {
                        v as u64
                    } else {
                        0
                    };
                }
                "label.version" => {
                    s.version =
                        (v.is_finite() && v >= 0.0 && v <= f64::from(u32::MAX)).then_some(v as u32);
                }
                _ => {
                    if let (Some(i), Some(role)) = (role_of, code(Some(v))) {
                        s.roles.push((i, role));
                    }
                }
            }
        }
    }
    Ok(Seconds {
        seconds: seconds
            .into_iter()
            .map(|(t, s)| (Timestamp::from_micros(t), s))
            .collect(),
        resources,
        corrupt,
    })
}

/// A bucket being built: the bucket, its combinations, ON-seconds, tag seconds, versions and overlap seconds.
type Acc = (
    LabelBucket,
    BTreeMap<Combo, u32>,
    BTreeMap<usize, u32>,
    BTreeMap<u8, u32>,
    BTreeSet<u32>,
    BTreeMap<u8, u32>,
);

/// Whether second `s` holds overlap `o`; `of_kind[i]` tells whether resource `i` is of one of its kinds.
fn holds(o: &Overlap, of_kind: &[bool], s: &LabelSecond) -> bool {
    o.tag < 64
        && s.tags & (1u64 << o.tag) != 0
        && s.roles.iter().any(|(i, role)| {
            of_kind.get(*i).copied().unwrap_or(false)
                && if o.dominant {
                    *role == 3
                } else {
                    matches!(role, 1..=3)
                }
        })
}

/// The rollup of one day and level from its per-second records.
pub fn compute(
    level: Level,
    day: Timestamp,
    seconds: &[(Timestamp, LabelSecond)],
    resources: &[(String, String)],
) -> LabelRollup {
    let mut buckets: BTreeMap<usize, Acc> = BTreeMap::new();
    let end = day.micros() + DAY_US;
    // Per overlap, whether each resource is of one of its kinds.
    let of_kind: Vec<Vec<bool>> = OVERLAPS
        .iter()
        .map(|o| {
            resources
                .iter()
                .map(|(kind, _)| o.kinds.contains(&kind.as_str()))
                .collect()
        })
        .collect();
    for (t, s) in seconds {
        if t.micros() < day.micros() || t.micros() >= end {
            continue;
        }
        let Some(state) = s.state else { continue };
        let index = ((t.micros() - day.micros()) / level.bucket_us()) as usize;
        let (b, combos, on, tags, versions, overlaps) = buckets.entry(index).or_default();
        b.index = index;
        b.seconds += 1;
        if let Some(c) = s.confidence {
            b.confidence_n += 1;
            b.confidence_sum += c;
        }
        if let Some(v) = s.version {
            versions.insert(v);
        }
        let dominant = s.roles.iter().find(|(_, r)| *r == 3).map(|(i, _)| *i);
        *combos
            .entry(Combo {
                state,
                dominant,
                workload: s.workload,
            })
            .or_default() += 1;
        for (i, role) in &s.roles {
            if matches!(role, 1..=3) {
                *on.entry(*i).or_default() += 1;
            }
        }
        for bit in 0..64u8 {
            if s.tags & (1 << bit) != 0 {
                *tags.entry(bit).or_default() += 1;
            }
        }
        for (o, k) in OVERLAPS.iter().zip(&of_kind) {
            if holds(o, k, s) {
                *overlaps.entry(o.code).or_default() += 1;
            }
        }
    }
    LabelRollup {
        level,
        day,
        resources: resources.to_vec(),
        buckets: buckets
            .into_values()
            .map(|(mut b, combos, on, tags, versions, overlaps)| {
                b.combos = combos.into_iter().collect();
                b.on = on.into_iter().collect();
                b.tags = tags.into_iter().collect();
                b.versions = versions.into_iter().collect();
                b.overlaps = overlaps.into_iter().collect();
                b
            })
            .collect(),
        overlaps_counted: true,
    }
}

/// The label rollups of the UTC days overlapping `[from, to)`: stored for days before the `label_rollup` mark,
/// computed from raw data and the open block for the later ones.
pub fn load(
    conn: &Connection,
    block: Option<&OpenBlock>,
    level: Level,
    from: Timestamp,
    to: Timestamp,
) -> Result<LabelRead, JobError> {
    let mut out = LabelRead::default();
    if to <= from {
        return Ok(out);
    }
    let done = mark(conn, LABEL_ROLLUP_KEY)?.map_or(i64::MIN, Timestamp::micros);
    let mut day = day_start(from);
    while day < to {
        let end = Timestamp::from_micros(day.micros() + DAY_US);
        let stored: Option<Vec<u8>> = if day.micros() < done {
            conn.query_row(
                "SELECT data FROM label_rollup WHERE level = ?1 AND day = ?2",
                (level.seconds(), day.micros()),
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        match stored.map(|b| decode(day, &b)) {
            Some(Ok(r)) => {
                if !r.buckets.is_empty() {
                    out.days.push(r);
                }
            }
            other => {
                if matches!(other, Some(Err(_))) {
                    out.corrupt_days.push(day);
                }
                let Seconds {
                    seconds,
                    resources,
                    corrupt: mut bad,
                } = read_seconds(conn, block, day, end)?;
                out.corrupt.append(&mut bad);
                let r = compute(level, day, &seconds, &resources);
                if !r.buckets.is_empty() {
                    out.days.push(r);
                }
            }
        }
        day = end;
    }
    Ok(out)
}
