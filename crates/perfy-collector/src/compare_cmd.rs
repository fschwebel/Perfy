//! The store side of Compare (advisor.md §7, §12.4; M7b.4): builds the two sides of
//! `perfy_analyze::compare` from what the store holds, read-only.
//!
//! - Units: with a label, the `perfy run` runs of that label (a stop mark with its result, paired with the
//!   latest start mark of the same label before it; without one the run starts `wall time` before its stop);
//!   otherwise the workload sessions overlapping the window, of one workload when one is given.
//! - Per unit: the session's frame rates (GAME), the run's wall and CPU times, the unit length, and the means
//!   of `cpu.tctl`, the discrete GPU's `gpu.temp` and `cpu.power.package` over the unit; its limiter seconds
//!   and coverage from the per-second records (labelled seconds over the unit's length) and its classifier
//!   versions.
//! - Per side: the workload mix of its units: the labelled seconds per workload of every unit compared (ACTIVE
//!   seconds with a stored label, from the per-second records read for the limiters), so that the mix check
//!   compares what is compared. The mix of every labelled second of the window called one Gaming session
//!   against one Compiling session comparable when both windows were mostly general use (LE-05). No coolant
//!   series exists yet, so the coolant check is reported as not checked.

use crate::workload_cmd::Names;
use perfy_analyze::compare::{self, Comparison, Metric, Side, Unit};
use perfy_analyze::inventory::GpuKind;
use perfy_analyze::label::State;
use perfy_analyze::mapper::{MachineFacts, gpu_device};
use perfy_analyze::workload::Workload;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::event::Event;
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, BTreeSet};

const SECOND_US: i64 = 1_000_000;
const DAY_US: i64 = 86_400 * SECOND_US;
/// Units per side at most (the most recent are kept).
pub const MAX_UNITS: usize = 500;

fn ctx<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// H4-03 (BC-1053): each raise of `perfy_analyze::record::CLASSIFIER_VERSION` above 1 with the workloads whose
/// stored labels it can change; a raise that changes none of the labels Compare reads (workload, state, dominant
/// resource) lists none. A second the new rules may move to or from a workload counts for both: v2 (the AI
/// rules) can relabel OTHER seconds as AI, v3 (GAME-FOCUS, GAME-LOWFPS) OTHER seconds as GAME, and v4
/// (X3D-PLACEMENT) changes a tag only, v5 (SPIN-CAP, DEC-150) relabels GAME seconds as CAPPED, v6 (CPU-SUPPORT
/// A6, CS-F01 and CS-F02: the plateau rule of `probable_power_limit`, the thermal limit from cHTC or TjMax;
/// COOLING-REF, DEC-152: `clock_deficit` against the episode's first seconds; CPU-SUPPORT A7: the CPU support tags
/// 38-43; the classifier review's fixes N3C-F04 to N3C-F08) changes tags only, and v7 (AI-GPU-IDLE, #83:
/// `g` includes the overall GPU utilisation) can move IDLE seconds of a GPU-only load into any workload and
/// make the GPU dominant in any of them (AI-OFFLOAD-SPILL, #84, and the GPU `power` and `thermal` tags of
/// GPU-POWER-CAP, #79, joined it: the first moves GPU seconds to another resource, the second changes tags and
/// the GPU score's confidence only), and v8 (PG-06: with two or more discrete GPUs the frame-related rules read the
/// card the frames are drawn on, and the AI rule, the MEM_BW offload rule and the COMMIT and MEM_BW causes the card
/// the model is on) can move seconds between OTHER, GAME and AI and change the dominant resource in any workload, on
/// machines with two or more discrete GPUs only (PG-05 joined it: no V-Cache CCD among groups whose kind is not
/// `ccd`, a tag change only), and v9 (TCTL, FPS-F01: the Tctl of a second from the Ryzen Master SDK, else PawnIO,
/// and never erased by a source without a value) changes tags only, and v10 (DEC-172: the BUILD list, the RENDER
/// workload ordered before AI, VM and MEDIA, rendering programs out of the GAME fallback; LV-03: IDLE seconds the gate
/// cannot judge become unlabelled) can move seconds between GAME, BUILD, RENDER, AI, VM, MEDIA and OTHER; VR is left
/// out (rule 1 is unchanged and first, and LV-03 changes only seconds without a workload), and v11 (#200: VR from
/// SteamVR's server and Virtual Desktop's streamer, rule 1, and more AI runtimes) can move seconds from any workload
/// to VR and from VM, MEDIA and OTHER to AI, and v12 (#202, DEC-196: VR from a compositor's GPU use, wired
/// headsets, and the `vr` mapping counted on it) can move seconds from any workload to VR, and v13 (249: the
/// `smr_cliff` write run and its concurrent-read test) changes a tag only, and v14 (308, BC-2952: a drive's class
/// found when its inventory model holds a whitespace run its key collapses) can change the DISK score, so the state
/// and the dominant resource, in any workload; the workload rules read no disk fact, and only machines with such a
/// drive see a change. A raise needs its row here (`every_classifier_version_has_its_row`).
const LABEL_CHANGES: [(u32, &[Workload]); 13] = [
    (2, &[Workload::Ai, Workload::Other]),
    (3, &[Workload::Game, Workload::Other]),
    (4, &[]),
    (5, &[Workload::Game]),
    (6, &[]),
    (
        7,
        &[
            Workload::Vr,
            Workload::Game,
            Workload::Build,
            Workload::Ai,
            Workload::Vm,
            Workload::Media,
            Workload::Other,
        ],
    ),
    (
        8,
        &[
            Workload::Vr,
            Workload::Game,
            Workload::Build,
            Workload::Ai,
            Workload::Vm,
            Workload::Media,
            Workload::Other,
        ],
    ),
    (9, &[]),
    (
        10,
        &[
            Workload::Game,
            Workload::Build,
            Workload::Render,
            Workload::Ai,
            Workload::Vm,
            Workload::Media,
            Workload::Other,
        ],
    ),
    (
        11,
        &[
            Workload::Vr,
            Workload::Game,
            Workload::Build,
            Workload::Render,
            Workload::Ai,
            Workload::Vm,
            Workload::Media,
            Workload::Other,
        ],
    ),
    (
        12,
        &[
            Workload::Vr,
            Workload::Game,
            Workload::Build,
            Workload::Render,
            Workload::Ai,
            Workload::Vm,
            Workload::Media,
            Workload::Other,
        ],
    ),
    (13, &[]),
    (
        14,
        &[
            Workload::Vr,
            Workload::Game,
            Workload::Build,
            Workload::Render,
            Workload::Ai,
            Workload::Vm,
            Workload::Media,
            Workload::Other,
        ],
    ),
];

/// The classifier version that wrote the rules a stored label of `version` and `workload` was labelled by, for
/// Compare: the newest raise at or below `version` that can change such a label, 1 when none can. Two labels
/// with the same value were labelled by the same rules, so a raise that changed only other workloads (a BUILD
/// session before and after the GAME change) does not make the two sides "not comparable". A second without a
/// workload counts as OTHER.
pub(crate) fn rules_version(version: u32, workload: Option<Workload>) -> u32 {
    let w = workload.unwrap_or(Workload::Other);
    LABEL_CHANGES
        .iter()
        .filter(|(v, changed)| *v <= version && changed.contains(&w))
        .map(|(v, _)| *v)
        .max()
        .unwrap_or(1)
}

/// How the units are chosen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    pub workload: Option<Workload>,
    pub label: Option<String>,
}

impl Filter {
    pub fn text(&self) -> String {
        match (&self.label, self.workload) {
            (Some(l), _) => format!("perfy run label {l:?}"),
            (None, Some(w)) => format!(
                "{} sessions",
                perfy_analyze::advice::words::workload_name(w)
            ),
            (None, None) => "all workload sessions".to_owned(),
        }
    }
}

/// The two windows of a comparison: explicit, or the `days` before and after `at` (a change event).
pub fn around(at: Timestamp, days: i64, now: Timestamp) -> [(Timestamp, Timestamp); 2] {
    let span = days.saturating_mul(DAY_US);
    let before = Timestamp::from_micros(at.micros().saturating_sub(span));
    let after = Timestamp::from_micros(
        at.micros()
            .saturating_add(span)
            .min(now.micros().max(at.micros())),
    );
    [(before, at), (at, after)]
}

/// The series a unit's means are read from.
struct Sources<'a> {
    cpu_temp: Vec<&'a SeriesEntry>,
    gpu_temp: Vec<&'a SeriesEntry>,
    cpu_power: Vec<&'a SeriesEntry>,
}

impl<'a> Sources<'a> {
    fn new(entries: &'a [SeriesEntry], facts: &MachineFacts) -> Sources<'a> {
        let discrete: Vec<&str> = facts
            .gpus
            .iter()
            .filter(|g| g.kind == Some(GpuKind::Discrete))
            .map(|g| g.device.as_str())
            .collect();
        let of = |metric: &str| {
            entries
                .iter()
                .filter(|e| e.metric == metric)
                .collect::<Vec<_>>()
        };
        Sources {
            cpu_temp: of("cpu.tctl"),
            gpu_temp: of("gpu.temp")
                .into_iter()
                .filter(|e| {
                    discrete.is_empty()
                        || EntityKey::parse(&e.entity)
                            .ok()
                            .and_then(|k| gpu_device(&k))
                            .is_some_and(|d| discrete.contains(&d.as_str()))
                })
                .collect(),
            cpu_power: of("cpu.power.package"),
        }
    }
}

fn mean_of(
    view: &StoreView,
    series: &[&SeriesEntry],
    from: Timestamp,
    to: Timestamp,
) -> Result<Option<f64>, String> {
    let (mut sum, mut n) = (0.0, 0u64);
    for e in series {
        for p in view
            .read_series(e.id, from, to)
            .map_err(ctx("read"))?
            .points
        {
            if let Some(v) = p.usable().filter(|v| v.is_finite()) {
                sum += v;
                n += 1;
            }
        }
    }
    Ok((n > 0).then(|| sum / n as f64))
}

/// Fills the means, limiters, coverage and versions of `u` from the store, and adds the unit's ACTIVE labelled
/// seconds per workload (code) to `mix`.
fn complete(
    view: &StoreView,
    names: &Names,
    sources: &Sources<'_>,
    u: &mut Unit,
    mix: &mut BTreeMap<u8, u64>,
) -> Result<(), String> {
    for (m, series) in [
        (Metric::CpuTemp, &sources.cpu_temp),
        (Metric::GpuTemp, &sources.gpu_temp),
        (Metric::CpuPower, &sources.cpu_power),
    ] {
        if let Some(v) = mean_of(view, series, u.start, u.end)? {
            u.values.push((m, v));
        }
    }
    let length = (u.end.micros_since(u.start) / SECOND_US).max(1);
    u.values.push((Metric::Duration, length as f64));
    let labels = crate::timeline::stored(view, u.start, u.end)?;
    let mut limiters: BTreeMap<String, u64> = BTreeMap::new();
    let mut versions = BTreeSet::new();
    let mut active = 0u64;
    for l in &labels {
        // H4-03: the version of the rules that labelled this second's workload, not the build's raise count.
        versions.extend(l.version.map(|v| rules_version(v, l.workload)));
        if l.state.is_none_or(|s| s == State::Idle) {
            continue;
        }
        active += 1;
        if let Some(w) = l.workload {
            let n = mix.entry(w.code()).or_default();
            *n = n.saturating_add(1);
        }
        if let Some(d) = l.dominant() {
            let r = names.resource(d.kind, d.entity.as_str());
            *limiters
                .entry(perfy_analyze::advice::workload_rules::resource_text(&r))
                .or_default() += 1;
        }
    }
    u.limiters = limiters.into_iter().collect();
    u.seconds = active;
    u.coverage = Some((labels.len() as f64 / length as f64).min(1.0));
    u.versions = versions.into_iter().collect();
    Ok(())
}

/// The `perfy run` units of `label` stopped within `[from, to)`.
fn runs(
    view: &StoreView,
    label: &str,
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<Unit>, String> {
    // Start marks may precede the window; read a day before it.
    let events = view
        .events(
            Timestamp::from_micros(from.micros().saturating_sub(DAY_US)),
            to,
        )
        .map_err(ctx("events"))?;
    let mut last_start: Option<Timestamp> = None;
    let mut out = Vec::new();
    for e in events {
        let Event::Mark {
            ts,
            stop,
            label: l,
            run,
            ..
        } = e
        else {
            continue;
        };
        if l != label {
            continue;
        }
        if !stop {
            last_start = Some(ts);
            continue;
        }
        let Some(r) = run else { continue };
        if ts < from || ts >= to {
            last_start = None;
            continue;
        }
        let wall = i64::try_from(r.wall_us).unwrap_or(i64::MAX);
        let start = last_start
            .filter(|s| *s <= ts)
            .unwrap_or_else(|| Timestamp::from_micros(ts.micros().saturating_sub(wall)));
        last_start = None;
        let mut values = vec![(Metric::WallTime, r.wall_us as f64 / 1e6)];
        if let Some(c) = r.cpu_us {
            values.push((Metric::CpuTime, c as f64 / 1e6));
        }
        out.push(Unit {
            start,
            end: ts.max(Timestamp::from_micros(
                start.micros().saturating_add(SECOND_US),
            )),
            workload: None,
            label: Some(l),
            values,
            limiters: Vec::new(),
            seconds: 0,
            coverage: None,
            versions: Vec::new(),
        });
    }
    Ok(out)
}

fn sessions(
    view: &StoreView,
    w: Option<Workload>,
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<Unit>, String> {
    Ok(view
        .sessions(from, to)
        .map_err(ctx("sessions"))?
        .rows
        .into_iter()
        .filter_map(|s| {
            let workload = Workload::from_code(s.workload)?;
            if w.is_some_and(|w| w != workload) {
                return None;
            }
            let mut values = Vec::new();
            if let Some(f) = s.fps_p50 {
                values.push((Metric::FpsP50, f));
            }
            if let Some(f) = s.fps_p1 {
                values.push((Metric::FpsP1, f));
            }
            Some(Unit {
                start: s.start,
                end: s.end,
                workload: Some(workload),
                label: None,
                values,
                limiters: Vec::new(),
                seconds: u64::from(s.seconds),
                coverage: None,
                versions: vec![rules_version(s.version, Some(workload))],
            })
        })
        .collect())
}

fn side(
    view: &StoreView,
    names: &Names,
    sources: &Sources<'_>,
    name: &str,
    (from, to): (Timestamp, Timestamp),
    filter: &Filter,
) -> Result<Side, String> {
    let mut units = match &filter.label {
        Some(l) => runs(view, l, from, to)?,
        None => sessions(view, filter.workload, from, to)?,
    };
    if units.len() > MAX_UNITS {
        units.drain(..units.len() - MAX_UNITS);
    }
    // LE-05: the mix of the units compared, not of every labelled second of the window.
    let mut mix: BTreeMap<u8, u64> = BTreeMap::new();
    for u in &mut units {
        complete(view, names, sources, u, &mut mix)?;
    }
    Ok(Side {
        name: name.to_owned(),
        from,
        to,
        units,
        mix: mix
            .into_iter()
            .filter_map(|(w, n)| Some((Workload::from_code(w)?, n)))
            .collect(),
        coolant_c: None,
    })
}

/// Compares the windows `a` and `b` of the store.
pub fn compare(
    view: &StoreView,
    a: (Timestamp, Timestamp),
    b: (Timestamp, Timestamp),
    filter: &Filter,
    names: (&str, &str),
) -> Result<Comparison, String> {
    for (x, y) in [a, b] {
        if x >= y {
            return Err("each window must end after it starts".to_owned());
        }
    }
    let entries = view.series().map_err(ctx("catalogue"))?;
    let facts = view
        .latest_inventory()
        .map_err(ctx("inventory"))?
        .map(|s| MachineFacts::from_items(s.items()))
        .unwrap_or_default();
    let label_names = Names::new(view, &entries)?;
    let sources = Sources::new(&entries, &facts);
    let sa = side(view, &label_names, &sources, names.0, a, filter)?;
    let sb = side(view, &label_names, &sources, names.1, b, filter)?;
    Ok(compare::compare(&sa, &sb, &filter.text()))
}

#[cfg(test)]
#[path = "compare_cmd_tests.rs"]
mod tests;
