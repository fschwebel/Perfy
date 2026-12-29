//! The store side of Compare (advisor.md §7, §12.4; M7b.4): builds the two sides of
//! `perfy_analyze::compare` from what the store holds, read-only.
//!
//! - Units: with a label, the `perfy run` runs of that label (a stop mark with its result, paired with the
//!   latest start mark of the same label before it; without one the run starts `wall time` before its stop, at most
//!   [`MAX_RUN_WALL_US`] before it: R476-B1, R476b2);
//!   otherwise the workload sessions overlapping the window, of one workload when one is given. A unit whose time
//!   falls in both windows (a session or a run across the boundary of a change, or in the overlap of two windows)
//!   cannot tell one side from the other: it is left out of both and named in a "not checked" line (item 453;
//!   it was a unit of both sides with the same numbers, so a long game around a change compared with itself).
//! - Per unit: the session's frame rates (GAME), the run's wall and CPU times, the unit length, and the means
//!   of `cpu.tctl`, the discrete GPU's `gpu.temp` and `cpu.power.package` over the unit; its limiter seconds
//!   and coverage from the per-second records (labelled seconds over the unit's length) and its classifier
//!   versions. Both are read in 4 h pieces, the job's interrupt checked between two (R476-B1).
//! - Per side: the workload mix of its units: the labelled seconds per workload of every unit compared (ACTIVE
//!   seconds with a stored label, from the per-second records read for the limiters), so that the mix check
//!   compares what is compared. The mix of every labelled second of the window called one Gaming session
//!   against one Compiling session comparable when both windows were mostly general use (LE-05). No coolant
//!   series exists yet, so the coolant check is reported as not checked.

use crate::advice_reads::{NotReadSeries, UnreadSeconds};
use crate::timeline::RowsLeftOut;
use crate::workload_cmd::Names;
use perfy_analyze::compare::{self, Comparison, Metric, Side, Unit};
use perfy_analyze::inventory::GpuKind;
use perfy_analyze::label::State;
use perfy_analyze::mapper::{MachineFacts, gpu_device};
use perfy_analyze::workload::Workload;
use perfy_model::identity::EntityKey;
use perfy_model::log::Logger;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::event::Event;
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

const SECOND_US: i64 = 1_000_000;
const DAY_US: i64 = 86_400 * SECOND_US;
/// Units per side at most (the most recent are kept).
pub const MAX_UNITS: usize = 500;
/// The longest run (R476-B1): the pipe refuses a stop mark of a longer one (`ipc::handlers::mark`), and a run without
/// its start mark starts at most this long before its stop, whatever an earlier build stored. A compare window lasts at
/// most 31 days (`ipc::advice_wire::MAX_COMPARE_WINDOW_US`), so a longer run can never be one of its units; the client's
/// value set the extent of the unit's reads, which the 4 h pieces and their interrupt checks now bound.
pub const MAX_RUN_WALL_US: u64 = 31 * 86_400_000_000;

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
/// drive see a change, so its row counts only where [`Reached::disk_model_run`] says so ([`DISK_MODEL_RUN_RAISES`]),
/// and v15 (322, DEC-224: S̃ centred on its second and the hysteresis without time holds; 309, DEC-223: a written-once 1 s
/// reading held across its gap, for the CPU limit tags and the thermal run) changes the state and the dominant
/// resource of seconds in every workload, and v16 (368, BC-3067: the VRAM `s` and `offload` baselines over the
/// process's whole run) can change the VRAM score, so the state and the dominant resource, of seconds in every
/// workload with a top GPU process, and v17 (404, REL-F05: `g` without the Video Codec and Copy engines, in the GPU
/// score and MEM_BW rule (i); REL-F21: a VR tie between the GPU and CPU_1T goes to the GPU) can change the GPU score,
/// so the state and the dominant resource, of seconds in every workload; the idle gate and the workload rules read
/// what they read before, and v18 (408, RD-08: the CAPPED tests on the refresh rate Windows ran the display at, else
/// the EDID preferred timing; BC-3142: `Inventory::render_gpu` by the graphics and compute load) can change the state
/// and the dominant resource of GAME seconds with frame data on any machine with an agent, and, on machines with two or
/// more discrete GPUs, move seconds between GAME (its fallback's GAME-LOWFPS streak reads the render card) and BUILD,
/// RENDER, AI, VM, MEDIA and OTHER; VR is left out (rule 1 reads no render card). Its row lists those workloads on
/// every machine: Compare does not read the GPU count of a unit, so a unit of a machine with one discrete GPU is
/// counted as reached, a "not comparable" that the labels themselves would not need; v19 (411, G-04, G-05, G-12) changes
/// tags only: NVIDIA's clock-event reasons set the GPU `power` and `thermal` tags, and four GPU tags are new; v20 (482,
/// BC-2640: the CAPPED tests read the preferred mode of the display that showed the foreground window, `display.0`'s
/// only without an index) can change the state and the dominant resource of GAME seconds with frame data, on machines
/// with two or more displays only; Compare does not read a unit's display count, so its row reaches every machine, as
/// v18's does.
/// A raise needs its row here (`every_classifier_version_has_its_row`).
const LABEL_CHANGES: [(u32, &[Workload]); 19] = [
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
    (
        15,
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
        16,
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
        17,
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
        18,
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
    // 411: tags only (NVIDIA's clock-event reasons and four GPU tags); states and roles are unchanged.
    (19, &[]),
    // 482: the CAPPED tests on the preferred mode of the game's display (GAME seconds with frame data).
    (20, &[Workload::Game]),
];

/// The raises of [`LABEL_CHANGES`] that change labels only on a machine whose inventory lists a disk model with a
/// whitespace run (v14, item 308, BC-2952): elsewhere the classifier finds the same disk facts before and after them
/// (`MachineFacts::has_disk_model_with_whitespace_run`). Every other raise reaches every machine.
const DISK_MODEL_RUN_RAISES: [u32; 1] = [14];

/// What Compare knows of the machine over the units it compares, for the raises whose label changes depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reached {
    /// Whether the raises of [`DISK_MODEL_RUN_RAISES`] count: an inventory snapshot in effect over a unit lists a disk
    /// model with a whitespace run, or Compare cannot tell ([`reached_read`]).
    pub disk_model_run: bool,
}

impl Reached {
    /// Every raise counts: the verdict when Compare cannot tell.
    pub(crate) const ALL: Reached = Reached {
        disk_model_run: true,
    };

    fn counts(self, raise: u32) -> bool {
        self.disk_model_run || !DISK_MODEL_RUN_RAISES.contains(&raise)
    }
}

/// The classifier version that wrote the rules a stored label of `version` and `workload` was labelled by, for
/// Compare: the newest raise at or below `version` that can change such a label on the machine (`reached`), 1 when
/// none can. Two labels with the same value were labelled by the same rules, so a raise that changed only other
/// workloads (a BUILD session before and after the GAME change), or only other machines (v14 where no disk model
/// holds a whitespace run), does not make the two sides "not comparable". A second without a workload counts as
/// OTHER.
pub(crate) fn rules_version(version: u32, workload: Option<Workload>, reached: Reached) -> u32 {
    let w = workload.unwrap_or(Workload::Other);
    LABEL_CHANGES
        .iter()
        .filter(|(v, changed)| *v <= version && changed.contains(&w) && reached.counts(*v))
        .map(|(v, _)| *v)
        .max()
        .unwrap_or(1)
}

/// How long before a unit the facts in effect still shape its labels: every state behind a per-second label is at
/// most 300 s deep (analytics.md §11.3, Determinism), so the facts of the 300 s before a unit count for it.
const FACTS_LOOKBACK_US: i64 = 300 * SECOND_US;

/// Whether the current run of failed inventory reads of Compare was logged (once per run of failures in the process;
/// a comparison whose inventory reads all succeed ends the run, [`compare`]). A read that succeeds does not end it on
/// its own: with part of the table damaged, the latest snapshot reads while the history does not, and each
/// comparison would log again.
static INVENTORY_UNREAD_LOGGED: AtomicBool = AtomicBool::new(false);

/// An inventory read of Compare: its value, or `None` when it failed, logged once per run of failed reads. The
/// inventory is an optional input of a comparison (BC-3043, AGENTS.md section 15): without it Compare names no
/// discrete GPU's temperature and no disk's medium, and counts raise 14 for every unit ([`reached_read`]).
fn inventory_read<T, E: std::fmt::Display>(read: Result<T, E>, log: &Logger) -> Option<T> {
    match read {
        Ok(v) => Some(v),
        Err(e) => {
            if !INVENTORY_UNREAD_LOGGED.swap(true, Ordering::Relaxed) {
                log.warn(
                    "compare",
                    &format!(
                        "the inventory was not read, so Compare goes on without its facts and counts classifier \
                         version 14 as a change for every unit: {e}"
                    ),
                );
            }
            None
        }
    }
}

/// What the inventory snapshots in effect over `units` tell of the machine (item 308). For each unit, the facts of
/// its seconds and of the [`FACTS_LOOKBACK_US`] before it: the snapshot in effect at that start (the last one taken
/// before it: the classifier applies a snapshot from the second after it was taken, `LabelEngine::step`) and those
/// taken until the unit's end, read as the classifier reads them (`MachineFacts::from_items`), one decoded snapshot
/// at a time. [`Reached::ALL`] when one of them lists a disk model with a whitespace run, and when Compare cannot
/// tell: a unit with no snapshot in effect at that start, a row of the range that does not decode, more rows within
/// the range than one read returns (`perfy_store::inventory::MAX_HISTORY`), or an inventory that cannot be read,
/// which is logged once per run of failed reads and does not fail Compare (AGENTS.md section 15). With the verdict,
/// whether the inventory read did not fail (true when nothing was read): [`compare`] ends a run of failed reads only
/// when all of its reads succeed (BC-3020).
fn reached_read(view: &StoreView, units: &[&Unit], log: &Logger) -> (Reached, bool) {
    let start =
        |u: &Unit| Timestamp::from_micros(u.start.micros().saturating_sub(FACTS_LOOKBACK_US));
    let (Some(from), Some(to)) = (
        units.iter().map(|u| start(u)).min(),
        units.iter().map(|u| u.end).max(),
    ) else {
        return (Reached::ALL, true);
    };
    let read = view.inventory_history_with(from, to, |s| {
        (
            s.taken_at,
            MachineFacts::from_items(s.items()).has_disk_model_with_whitespace_run(),
        )
    });
    let Some(read) = inventory_read(read, log) else {
        return (Reached::ALL, false);
    };
    if read.truncated || read.skipped > 0 {
        return (Reached::ALL, true);
    }
    // By time: the snapshot before the range, then those within it.
    let snapshots: Vec<(Timestamp, bool)> = read.before.into_iter().chain(read.within).collect();
    let disk_model_run = units.iter().any(|u| {
        let from = start(u);
        let Some(first) = snapshots.iter().rposition(|(t, _)| *t < from) else {
            return true;
        };
        // The snapshot in effect at `from` (taken before it), then those taken before the unit's end.
        snapshots
            .iter()
            .skip(first)
            .take_while(|(t, _)| *t < u.end)
            .any(|(_, run)| *run)
    });
    (Reached { disk_model_run }, true)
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

/// The series a unit's means are read from, and the catalogue its per-second records are read with.
struct Sources<'a> {
    entries: &'a [SeriesEntry],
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
            entries,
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

/// The span a unit's samples and per-second records are read in (R476-B1): one raw block of 4 h, on the UTC block
/// grid, so that a unit as long as a compare window holds one piece's points at a time, and the job's interrupt is
/// checked between two pieces.
const PIECE_US: i64 = 4 * 3600 * SECOND_US;

/// `[from, to)` in pieces of at most [`PIECE_US`] that end on the UTC block grid; none when `to <= from`.
fn pieces(from: Timestamp, to: Timestamp) -> impl Iterator<Item = (Timestamp, Timestamp)> {
    let end = to.micros();
    let mut a = from.micros();
    std::iter::from_fn(move || {
        if a >= end {
            return None;
        }
        let next = a
            .div_euclid(PIECE_US)
            .saturating_add(1)
            .saturating_mul(PIECE_US)
            .min(end);
        // A grid step that cannot move (at the end of the time range) ends the pieces there.
        let b = if next > a { next } else { end };
        let piece = (Timestamp::from_micros(a), Timestamp::from_micros(b));
        a = b;
        Some(piece)
    })
}

/// The mean of the usable samples of `series` over `[from, to)`. Item 530 (BC-977): the samples of a stored block that
/// does not decode are left out of it and their spans added to `unread` (named in the side's "not checked" line);
/// before, they read as seconds without a sample, and nothing said that the mean left them out. Item 637 (BC-3771):
/// each read's spans go to the holder as the read returns them ([`NotReadSeries`], at most
/// [`crate::advice_reads::MAX_HELD_SPANS`] extents); before, a list gathered those of every series and piece read.
fn mean_of(
    view: &StoreView,
    series: &[&SeriesEntry],
    (from, to): (Timestamp, Timestamp),
    unread: &mut NotReadSeries,
) -> Result<Option<f64>, String> {
    let (mut sum, mut n) = (0.0, 0u64);
    for e in series {
        for (a, b) in pieces(from, to) {
            crate::advice_cmd::checkpoint()?;
            let read = crate::advice_reads::read_known(view, e, a, b).map_err(ctx("read"))?;
            unread.add(&e.metric, &e.entity, &read.unread);
            for p in read.points {
                if let Some(v) = p.usable().filter(|v| v.is_finite()) {
                    sum += v;
                    n += 1;
                }
            }
        }
    }
    Ok((n > 0).then(|| sum / n as f64))
}

/// The label series of the fields Compare reads from a unit's per-second records: the state, the workload, the version
/// and the roles (the dominant resource). Item 514 (BC-3321): a block of another label series that does not decode
/// changes nothing (it made the seconds of its block unlabelled, so a `label.tags` block flipped the coverage check).
fn compared_field(metric: &str) -> bool {
    matches!(metric, "label.state" | "label.workload" | "label.version")
        || crate::timeline::role_field(metric)
}

/// Fills the means, limiters, coverage and versions of `u` from the store (the versions of the rules that labelled
/// its seconds on the machine `reached`), adds the unit's ACTIVE labelled seconds per workload (code) to `mix`, the
/// seconds whose stored label block does not decode to `unread`, and those whose temperature or power samples do not
/// (left out of the means, item 530) to `means_unread`.
///
/// Item 514 (BC-977): those seconds are unknown, neither labelled nor unlabelled: they are left out of the unit's
/// records (its limiters, its mix and its versions) and of the length its coverage is taken over; a unit with no
/// other second has no coverage. Before, a block of any label series read left them out of the records only, so they
/// counted as unlabelled seconds.
fn complete(
    view: &StoreView,
    (names, sources): (&Names, &Sources<'_>),
    reached: Reached,
    u: &mut Unit,
    (mix, unread, means_unread): (
        &mut BTreeMap<u8, u64>,
        &mut UnreadSeconds,
        &mut UnreadSeconds,
    ),
) -> Result<(), String> {
    // Item 530 (BC-977): each mean leaves out the samples of its series that did not read; the unit's seconds that
    // some mean left out are counted once.
    let mut spans = NotReadSeries::default();
    for (m, series) in [
        (Metric::CpuTemp, &sources.cpu_temp),
        (Metric::GpuTemp, &sources.gpu_temp),
        (Metric::CpuPower, &sources.cpu_power),
    ] {
        if let Some(v) = mean_of(view, series, (u.start, u.end), &mut spans)? {
            u.values.push((m, v));
        }
    }
    let left_out = spans.seconds();
    means_unread.add(left_out.seconds, left_out.cause.as_deref());
    let length = (u.end.micros_since(u.start) / SECOND_US).max(1);
    u.values.push((Metric::Duration, length as f64));
    let mut limiters: BTreeMap<String, u64> = BTreeMap::new();
    let mut versions = BTreeSet::new();
    let (mut active, mut labelled, mut unknown) = (0u64, 0u64, 0u64);
    // R476-B1: piece by piece, so that the records of one piece are held at a time.
    for (a, b) in pieces(u.start, u.end) {
        crate::advice_cmd::checkpoint()?;
        let read = crate::timeline::stored_labels(
            view,
            sources.entries,
            (a, b),
            compared_field,
            &mut crate::advice_reads::SeriesReads::plain(),
        )?;
        let seconds = crate::advice_reads::span_seconds(&read.unread);
        unknown = unknown.saturating_add(seconds);
        unread.add(seconds, read.unread.first().map(|s| &*s.cause));
        let labels = read.labels;
        labelled = labelled.saturating_add(labels.len() as u64);
        for l in &labels {
            // H4-03: the version of the rules that labelled this second's workload, not the build's raise count.
            versions.extend(l.version.map(|v| rules_version(v, l.workload, reached)));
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
                let n = limiters
                    .entry(perfy_analyze::advice::workload_rules::resource_text(&r))
                    .or_default();
                *n = n.saturating_add(1);
            }
        }
    }
    u.limiters = limiters.into_iter().collect();
    u.seconds = active;
    let known = u64::try_from(length).unwrap_or(0).saturating_sub(unknown);
    u.coverage = (known > 0).then(|| (labelled as f64 / known as f64).min(1.0));
    u.versions = versions.into_iter().collect();
    Ok(())
}

/// Item 514 (BC-977): the "not checked" line of the seconds of a side's units whose stored label block does not decode
/// (`None` without one): "the labels of 900 s of the units of after, not read (label.state: the block of ... does not
/// decode (...)): left out of their coverage, limiters, workload mix and classifier versions".
fn unread_line(side: &str, unread: &UnreadSeconds) -> Option<String> {
    let cause = unread.cause.as_ref().filter(|_| unread.seconds > 0)?;
    Some(format!(
        "the labels of {} s of the units of {side}, not read ({cause}): left out of their coverage, limiters, \
         workload mix and classifier versions",
        unread.seconds
    ))
}

/// What a side's read of its run marks left out: the event rows it refused (item 519, BC-3329), how many and why the
/// newest of them (by row id) was refused; and the older rows past `event::MAX_EVENT_ROWS` it did not read (review
/// 597-correctness-2, BC-911).
#[derive(Debug, Default, Clone, PartialEq)]
struct MarksLeftOut {
    refused: u32,
    why: Option<String>,
    older: u64,
}

/// The "not checked" lines of the event rows that the read of a side's run marks left out (none without any). Item 519
/// (BC-3329, 519-correctness-2), the rows it refused: "the runs of after: 2 stored event row(s) of the window and the
/// day before it could not be read (the newest: invalid data: mark bits): a run they record may be missing". Review
/// 597-correctness-2 (BC-911), the older rows past the read's cap: "the runs of after: more than 50000 stored event
/// rows in the window and the day before it, the newest read; 12 older one(s) not read: a run they record may be
/// missing".
fn marks_left_lines(side: &str, left: &MarksLeftOut) -> Vec<String> {
    let mut lines = Vec::new();
    if left.older > 0 {
        lines.push(format!(
            "the runs of {side}: more than {} stored event rows in the window and the day before it, the newest read; \
             {} older one(s) not read: a run they record may be missing",
            perfy_store::event::MAX_EVENT_ROWS,
            left.older
        ));
    }
    if let Some(why) = left.why.as_ref().filter(|_| left.refused > 0) {
        lines.push(format!(
            "the runs of {side}: {} stored event row(s) of the window and the day before it could not be read (the \
             newest: {why}): a run they record may be missing",
            left.refused
        ));
    }
    lines
}

/// Item 530 (BC-977): the "not checked" line of the seconds of a side's units whose temperature or power samples come
/// from a stored block that does not decode (`None` without one): "the temperature or power samples of 900 s of the
/// units of after, not read (cpu.tctl: the block of ... does not decode (...)): left out of their means".
fn means_unread_line(side: &str, unread: &UnreadSeconds) -> Option<String> {
    let cause = unread.cause.as_ref().filter(|_| unread.seconds > 0)?;
    Some(format!(
        "the temperature or power samples of {} s of the units of {side}, not read ({cause}): left out of their means",
        unread.seconds
    ))
}

/// The `perfy run` units of `label` stopped within `[from, to)`, and the event rows the read of their marks left out.
fn runs(
    view: &StoreView,
    label: &str,
    from: Timestamp,
    to: Timestamp,
) -> Result<(Vec<Unit>, MarksLeftOut), String> {
    // Start marks may precede the window; read a day before it.
    let read = view
        .events_read(
            Timestamp::from_micros(from.micros().saturating_sub(DAY_US)),
            to,
        )
        .map_err(ctx("events"))?;
    // The disk-full rows before the read's range (`refused_before`) hold no mark.
    let left = MarksLeftOut {
        refused: read.refused,
        why: read.reason.map(|why| why.to_string()),
        older: read.left_out,
    };
    let mut last_start: Option<Timestamp> = None;
    let mut out = Vec::new();
    for e in read.events {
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
        // R476-B1, R476b2: a run without its start mark starts its wall time before its stop, at most
        // MAX_RUN_WALL_US before it: `wall_us` is the client's value (an earlier build stored any), and it set the
        // extent of the unit's reads. A long legitimate run (72 h) keeps its whole span; its wall time is the one it
        // reported.
        let wall = i64::try_from(r.wall_us.min(MAX_RUN_WALL_US)).unwrap_or(i64::MAX);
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
    Ok((out, left))
}

/// The sessions of `[from, to)` as units (of workload `w` when given), and the session rows the read left out
/// (item 597, BC-911).
fn sessions(
    view: &StoreView,
    w: Option<Workload>,
    from: Timestamp,
    to: Timestamp,
) -> Result<(Vec<Unit>, RowsLeftOut), String> {
    let read = view.sessions(from, to).map_err(ctx("sessions"))?;
    let left = RowsLeftOut::of(&read);
    let units = read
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
                // From the unit's stored labels, as for a run (`complete`).
                versions: Vec::new(),
            })
        })
        .collect();
    Ok((units, left))
}

/// Item 597 (BC-911): the "not checked" lines of the session rows a side's read left out (none without any): "the
/// sessions of after: more than 10000 stored session rows in the window, the newest read; 12 older one(s) not read: a
/// unit they record may be missing", and "the sessions of after: 2 stored session row(s) of the window could not be
/// read: a unit they record may be missing".
fn sessions_left_lines(side: &str, left: RowsLeftOut) -> Vec<String> {
    let mut lines = Vec::new();
    if left.older > 0 {
        lines.push(format!(
            "the sessions of {side}: more than {} stored session rows in the window, the newest read; {} older one(s) \
             not read: a unit they record may be missing",
            perfy_store::labels::MAX_ROWS,
            left.older
        ));
    }
    if left.corrupt > 0 {
        lines.push(format!(
            "the sessions of {side}: {} stored session row(s) of the window could not be read: a unit they record may \
             be missing",
            left.corrupt
        ));
    }
    lines
}

/// Item 597 (BC-911): the "not checked" line of the units a side left out over [`MAX_UNITS`] (`None` within it): "the
/// units of after: the newest 500 of the 640 read compared, the older ones left out". The total counts the units built
/// from the rows read (review 597-tests-3): rows the reads left out are named by their own lines.
fn units_cap_line(side: &str, units: usize) -> Option<String> {
    (units > MAX_UNITS).then(|| {
        format!(
            "the units of {side}: the newest {MAX_UNITS} of the {units} read compared, the older ones left out"
        )
    })
}

/// The units of the window `(from, to)` of the side named `side`: the runs of the filter's label, else its workload's
/// sessions; the most recent [`MAX_UNITS`]. With the "not checked" lines of what the reads and the cap left out: the
/// event rows the read of the runs' marks refused or did not read (item 519; review 597-correctness-2), the session
/// rows the read of the sessions left out (item 597).
fn units(
    view: &StoreView,
    side: &str,
    (from, to): (Timestamp, Timestamp),
    filter: &Filter,
) -> Result<(Vec<Unit>, Vec<String>), String> {
    let (mut units, mut lines) = match &filter.label {
        Some(l) => {
            let (units, left) = runs(view, l, from, to)?;
            (units, marks_left_lines(side, &left))
        }
        None => {
            let (units, left) = sessions(view, filter.workload, from, to)?;
            (units, sessions_left_lines(side, left))
        }
    };
    lines.extend(units_cap_line(side, units.len()));
    if units.len() > MAX_UNITS {
        units.drain(..units.len() - MAX_UNITS);
    }
    Ok((units, lines))
}

/// Item 453 (review 447, C2-02): whether `u`'s time falls in both windows.
fn in_both(u: &Unit, a: (Timestamp, Timestamp), b: (Timestamp, Timestamp)) -> bool {
    let overlaps = |(from, to): (Timestamp, Timestamp)| u.start < to && u.end > from;
    overlaps(a) && overlaps(b)
}

/// Item 453: the "not checked" line that names the units left out of both sides (`None` without one): "the
/// Gaming session of 3.0 h that spans both windows, left out of both sides", or for several "2 sessions that
/// span both windows (Gaming 3.0 h, Compiling 5 min), left out of both sides" (at most three named).
fn left_out_line(units: &[Unit]) -> Option<String> {
    const NAMED: usize = 3;
    let first = units.first()?;
    let runs = first.label.is_some();
    let span = |u: &Unit| {
        perfy_analyze::advice::words::duration(
            u64::try_from(u.end.micros().saturating_sub(u.start.micros()) / SECOND_US).unwrap_or(0),
        )
    };
    let name = |u: &Unit| match u.workload {
        Some(w) if !runs => format!(
            "{} {}",
            perfy_analyze::advice::words::workload_name(w),
            span(u)
        ),
        _ => span(u),
    };
    if let [one] = units {
        let what = match one.workload {
            Some(w) if !runs => {
                format!("{} session", perfy_analyze::advice::words::workload_name(w))
            }
            _ if runs => "run".to_owned(),
            _ => "session".to_owned(),
        };
        return Some(format!(
            "the {what} of {} that spans both windows, left out of both sides",
            span(one)
        ));
    }
    let mut named: Vec<String> = units.iter().take(NAMED).map(name).collect();
    if units.len() > NAMED {
        named.push(format!("and {} more", units.len() - NAMED));
    }
    Some(format!(
        "{} {} that span both windows ({}), left out of both sides",
        units.len(),
        if runs { "runs" } else { "sessions" },
        named.join(", ")
    ))
}

/// One side of the comparison, with its "not checked" lines of the unit seconds whose labels were not read (item 514)
/// and of those whose samples were left out of the means (item 530).
fn side(
    view: &StoreView,
    labels: (&Names, &Sources<'_>),
    reached: Reached,
    (name, (from, to)): (&str, (Timestamp, Timestamp)),
    mut units: Vec<Unit>,
) -> Result<(Side, Vec<String>), String> {
    // LE-05: the mix of the units compared, not of every labelled second of the window.
    let mut mix: BTreeMap<u8, u64> = BTreeMap::new();
    let (mut unread, mut means_unread) = (UnreadSeconds::default(), UnreadSeconds::default());
    for u in &mut units {
        complete(
            view,
            labels,
            reached,
            u,
            (&mut mix, &mut unread, &mut means_unread),
        )?;
    }
    Ok((
        Side {
            name: name.to_owned(),
            from,
            to,
            units,
            mix: mix
                .into_iter()
                .filter_map(|(w, n)| Some((Workload::from_code(w)?, n)))
                .collect(),
            coolant_c: None,
        },
        unread_line(name, &unread)
            .into_iter()
            .chain(means_unread_line(name, &means_unread))
            .collect(),
    ))
}

/// Compares the windows `a` and `b` of the store; `log` takes what is read with a fallback instead of failing the
/// comparison ([`reached_read`]).
pub fn compare(
    view: &StoreView,
    a: (Timestamp, Timestamp),
    b: (Timestamp, Timestamp),
    filter: &Filter,
    names: (&str, &str),
    log: &Logger,
) -> Result<Comparison, String> {
    for (x, y) in [a, b] {
        if x >= y {
            return Err("each window must end after it starts".to_owned());
        }
    }
    let entries = view.series().map_err(ctx("catalogue"))?;
    let latest = view.latest_inventory();
    let latest_read = latest.is_ok();
    let facts = inventory_read(latest, log)
        .flatten()
        .map(|s| MachineFacts::from_items(s.items()))
        .unwrap_or_default();
    let label_names = Names::from_facts(facts.clone(), &entries);
    let sources = Sources::new(&entries, &facts);
    let ((mut ua, left_a), (mut ub, left_b)) = (
        units(view, names.0, a, filter)?,
        units(view, names.1, b, filter)?,
    );
    // Item 453: a unit in both windows is left out of both, before the means and the workload mix.
    let mut spanning: Vec<Unit> = Vec::new();
    for u in ua.iter().chain(&ub).filter(|u| in_both(u, a, b)) {
        if !spanning.iter().any(|s| {
            (s.start, s.end, s.workload, &s.label) == (u.start, u.end, u.workload, &u.label)
        }) {
            spanning.push(u.clone());
        }
    }
    spanning.sort_by_key(|u| u.start);
    ua.retain(|u| !in_both(u, a, b));
    ub.retain(|u| !in_both(u, a, b));
    // Item 308: one verdict for both sides, so that two units labelled by one version keep one rules version.
    let (reached, history_read) =
        reached_read(view, &ua.iter().chain(&ub).collect::<Vec<_>>(), log);
    if latest_read && history_read {
        // Every inventory read of this comparison succeeded: a later failure starts a new run and is logged.
        INVENTORY_UNREAD_LOGGED.store(false, Ordering::Relaxed);
    }
    let labels = (&label_names, &sources);
    let (sa, unread_a) = side(view, labels, reached, (names.0, a), ua)?;
    let (sb, unread_b) = side(view, labels, reached, (names.1, b), ub)?;
    let mut comparison = compare::compare(&sa, &sb, &filter.text());
    comparison.not_checked.extend(left_out_line(&spanning));
    comparison.not_checked.extend(unread_a);
    comparison.not_checked.extend(unread_b);
    comparison.not_checked.extend(left_a);
    comparison.not_checked.extend(left_b);
    Ok(comparison)
}

#[cfg(test)]
#[path = "compare_cmd_tests.rs"]
mod tests;
