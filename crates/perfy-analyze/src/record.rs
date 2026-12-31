//! The stored per-second record (analytics.md §11.1, M6b): the label of each second as series of the `labels`
//! sample group, source `analytics`, in the catalogue (`label.*` rows of `perfy_model::metrics`).
//!
//! - System series: `label.state`, `label.workload`, `label.reason`, `label.confidence`, `label.headroom`,
//!   `label.tags` (bitset, bit = tag code) and `label.version` (the classifier version, [`CLASSIFIER_VERSION`]).
//! - Per resource, on the entity of the resource (CPU_ALL and CPU_1T on the CPU package; MEM, COMMIT and
//!   MEM_BW on `mem`; GPU and VRAM on the GPU; DISK on the disk; NET on the interface): `label.score.<kind>`
//!   (S̃, missing while unknown or IDLE) and `label.role.<kind>` ([`Role`]: OFF, ON, ON but excluded, dominant).
//! - With CPU_ALL, on the CPU package: `label.clock.reference`, the reference clock of the current CPU_ALL run
//!   (`tags::EpisodeClock`; missing outside a run and in its first 10 s), which Explain, the cross scan and the
//!   cool-start read take instead of rebuilding it from a part of the run (N3C-F01).
//!
//! Storing labels as series gives them the store's crash safety (stage rows), sealing, day compaction, raw
//! retention (30 days), rollups and range queries; the label rollups (`perfy_store::labels`) and episodes and
//! sessions live in their own tables. The record is written for every second, IDLE included (state 1).

use crate::Inventory;
use crate::label::{LabelReason, State, Tags};
use crate::mapper::Layout;
use crate::pipeline::TickLabel;
use crate::score::{ResourceId, ResourceKind, resources};
use crate::workload::Workload;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKey};
use perfy_model::metrics;
use perfy_model::time::Timestamp;

/// Version of the classifier whose labels are stored; raised when a rule change alters labels. 2: the AI rules
/// (AI.1, AI.2: per-process GPU memory, tags 31-37) and MEM_BW `caused_by=VRAM` on an offload (D24, DEC-135).
/// 3: GAME kept behind Perfy's own window and for 5 s behind another app while the game presents (GAME-FOCUS),
/// and GAME confirmed from 10 fps in flip or full-screen mode or with the dGPU near full load (GAME-LOWFPS,
/// DEC-140). 4: `x3d_misplaced` from the V-Cache CCD of the inventory (the CCD with the larger L3) and the parked
/// flags of the other CCD, without the Game Mode clause (X3D-PLACEMENT). 5: a GAME second whose frame time is
/// pinned to a steady target while the CPU is busy for the whole frame is CAPPED by a spin-waiting limiter
/// (`CAPPED_SPIN`), with the headroom from GPU busy (SPIN-CAP, DEC-150). 6: tags only: `probable_power_limit` from a
/// measured limit or the in-episode plateau instead of a 200 W prior (CS-F01), `thermal_limit` against the SDK's cHTC
/// or the model's TjMax, Intel's throttle bits (CS-F02, CPU-SUPPORT A6), `clock_deficit` against the clock of the
/// episode's first 10 s (COOLING-REF, DEC-152), the CPU support tags 38-43 (`ecore_misplaced` to `prochot`,
/// CPU-SUPPORT A7), and the classifier review's fixes: temperature limits and clocks in a plausible range, the
/// broker's and the SDK's limits present for 5 s after their last sample, an inferred PL1 or PL2 counted once when
/// they are equal, `ecore_misplaced` on Intel hybrids without V-Cache only (N3C-F04 to N3C-F08). One raise for all:
/// no version 5 or 6 build ran as a service before them (0.1.333 has version 4). 7: `g` includes
/// the overall GPU utilisation (AI-GPU-IDLE, #83), host buffers of a CPU/GPU split are not a spill below full
/// VRAM (AI-OFFLOAD-SPILL, #84), and the GPU `power` and `thermal` tags from the agent's measured limits, else the
/// per-model priors (GPU-POWER-CAP, #79); one raise for all, no version 7 build ran as a service before them.
/// 8: with two or more discrete GPUs, the frame-related rules read the card the frames are drawn on
/// (`Inventory::render_gpu`: PresentMon's GPU busy, the HAGS bias, the PresentMon coverage, the quantised-but-limited
/// override, the frame verdict's exclusions, GAME-LOWFPS), the AI rule finds a runtime by its memory on any discrete
/// card, and the MEM_BW offload rule and the COMMIT and MEM_BW causes read the card the model is on (PG-06); and,
/// tags only, no V-Cache CCD among groups whose kind fact is not `ccd`, so no `x3d_misplaced` on AMD parts with two
/// core types (PG-05). Labels on machines with one discrete GPU and one core type do not change (the relabel of
/// DEC-153 recomputes them after the upgrade); one raise for both, no version 8 build ran as a service before them.
/// 9: tags only: a second's `cpu.tctl` is the Ryzen Master SDK's when it has one, else PawnIO's, and a source
/// without a value no longer erases the other's reading (TCTL, BC-2740, FPS-F01), so `thermal_limit` and the
/// plateau rule of `probable_power_limit` read the Tctl of the seconds where one source had none; the relabel of
/// DEC-153 recomputes the stored seconds after the upgrade (decided 2026-11-02).
/// 10: the BUILD seed list of DEC-172 (94 stems and the GCC and GHC forms), the RENDER workload (rule 4, code 8: the
/// CPU, GPU and hardware-encode routes, the tags `render_cpu`, `render_gpu`, `render_hwenc`, the grace; rendering
/// programs never GAME by presenting), RENDER runs of `perfy run --workload render`, and LV-03 with its review fixes:
/// a second the idle gate cannot judge is unlabelled instead of IDLE at confidence 0 (judged off the IDLE process grid
/// by its other gate inputs, LV-SR-01), and a short stall keeps the classifier's state (LV-SR-03). One raise for all:
/// no build with any of them ran as a service before it; the relabel of DEC-153 recomputes the stored seconds.
/// 11 (#200): the VR streaming runtimes and the AI tools of APP-COVERAGE. 12 (#202, DEC-196): the VR compositor rule
/// (wired headsets) and the `vr` mapping counted on the dGPU 3D or Compute share. 13 (249, AR-08): tags only: the
/// `smr_cliff` write run continues through busy seconds that still write at 1 MB/s or more, and a hit needs reads below
/// 5 MB/s; the relabel of DEC-153 recomputes the stored seconds. 14 (308, BC-2952): a drive's facts are found when
/// its inventory model holds a whitespace run its entity key collapses (`mapper::MachineFacts::disk`, word by word):
/// such a drive had no class unless NVMe health series made it flash, so it was scored with the hard-disk formula and
/// had none of the tags that need a class (`smr_cliff`, `stutter_disk`, `nvme_thermal`). Its DISK score, so the state and
/// the dominant resource of its seconds, can change in any workload; labels of machines without such a drive do not
/// change. The relabel of DEC-153 recomputes the stored seconds. 15 (322, DEC-224): S̃ is the median of the raw S of
/// t − 2 … t + 2, centred on its second (a label is settled 2 s after its second), and the ON/OFF hysteresis has no
/// time holds (ON at S̃ ≥ .6, OFF below .4): the state, roles, dominant resource and tags of seconds of every workload
/// can change. The same raise covers the 1 s readings the collector holds across a written-once gap (309, DEC-223), so that
/// a contended second keeps its `ppt_limit` tag and its thermal run (the mapper reads no TDC or EDC series, so
/// `tdc_limit` and `edc_limit` do not fire from stored data). The relabel of
/// DEC-153 recomputes the stored seconds. 16 (368, BC-3067): the VRAM `s` baseline and the `offload` tag's `shared_p`
/// baseline are lowered over the process's whole run by every level it holds for 30 s, not set over its first 30 s
/// only (`score::NonLocalBaseline`; the AI state restarts at a gap in the input), so a game or a runtime that
/// already spilled when the collector started is judged once its non-local memory drops for good: the VRAM
/// score, so the state and dominant resource, and the `spill`, `offload` and dependent tags of GAME, RENDER and AI
/// seconds can change. The relabel of DEC-153 recomputes the stored seconds. 17 (404, REL-F05, REL-F21): `g` leaves
/// the video codec and copy engines out (`GpuSignals::load`: the highest of the 3D, Compute and Other engines and the
/// vendor library's overall reading, ADLX or NVML; PDH's overall reading, the busiest engine of any class, only in a
/// second without an engine class reading), in the GPU score and in MEM_BW rule (i), so a saturated encoder or copy
/// engine no longer turns the GPU ON; and a tie of a VR second between the GPU and CPU_1T goes to the GPU
/// (`label::tie_rank_vr`). The GPU score, so the state and the dominant resource, of seconds of every workload can
/// change, and the dominant resource of VR seconds; the idle gate and the workload rules read what they read before.
/// The relabel of DEC-153 recomputes the stored seconds. 18 (408, RD-08, BC-3160, BC-3142): the CAPPED tests and the
/// spin-waiting limiter's targets read the refresh rate Windows ran the display of the foreground window at in the
/// second (`session.display.refresh`, item 406; `Inventory::display_of`), and the monitor's EDID preferred timing only
/// without it (seconds stored before item 406, no agent, a failed read): a monitor whose EDID prefers 60 Hz and that
/// Windows runs at 144 Hz had its vsync at 144 fps not CAPPED, and one that prefers 144 Hz run at 60 Hz had a 72 fps
/// frame time taken for two refresh periods (`vsync_quantised`). So
/// the state, the reason, the headroom, the `vsync_quantised` tag and the dominant resource of GAME seconds with frame
/// data can change. In the same raise, with two or more discrete GPUs, `Inventory::render_gpu` picks the card by its
/// graphics and compute load (`GpuSignals::load`) instead of the activity of every engine, so a card that only encodes
/// is not taken for the one the frames are drawn on: the GAME fallback's streak (GAME-LOWFPS) and the frame-related
/// rules read the right card, which can move seconds between GAME and the workloads after it. The relabel of DEC-153
/// recomputes the stored seconds. 19 (411, G-04, G-05, G-12; tags only): NVIDIA's clock-event reasons set the GPU
/// `power` (SW Power Cap) and `thermal` (SW or HW Thermal Slowdown) tags, which an NVIDIA card never had (no per-model
/// prior); and four GPU tags are new: `gpu_hw_thermal`, `gpu_fan_stopped`, `gpu_hot_gap` and `pcie_slow`. States,
/// roles and dominant resources are unchanged; the relabel of DEC-153 recomputes the stored seconds' tags. 20 (482,
/// BC-2640): the CAPPED tests and the spin-waiting limiter's target read the preferred mode and the VRR flag of the
/// display that showed the foreground window in the second (`session.display.index`, item 466;
/// `Inventory::display_of`), `display.0`'s only without an index, and none for an index the snapshot in effect does
/// not list (a display connected since it was taken, R483-F1). So, on a PC with two or more displays, the state,
/// reason, headroom, `vsync_quantised` tag and dominant resource of GAME seconds with frame data and an index but no
/// running rate (a failed or implausible rate read) can change; the relabel of DEC-153 recomputes the stored seconds.
pub const CLASSIFIER_VERSION: u32 = 20;
/// Source of the label series.
pub const SOURCE: &str = "analytics";

/// The role of a resource in one second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Role {
    Off = 0,
    On = 1,
    /// ON, but suppressed or marked `caused_by` another ON resource (§8 e).
    Excluded = 2,
    Dominant = 3,
}

impl Role {
    pub fn from_code(code: u8) -> Option<Role> {
        [Role::Off, Role::On, Role::Excluded, Role::Dominant]
            .into_iter()
            .find(|r| *r as u8 == code)
    }
}

/// The metric suffix of a resource kind (`label.score.<suffix>`, `label.role.<suffix>`).
pub const fn suffix(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::CpuAll => "cpu_all",
        ResourceKind::Cpu1T => "cpu_1t",
        ResourceKind::Mem => "mem",
        ResourceKind::Commit => "commit",
        ResourceKind::MemBw => "mem_bw",
        ResourceKind::Gpu => "gpu",
        ResourceKind::Vram => "vram",
        ResourceKind::Disk => "disk",
        ResourceKind::Net => "net",
    }
}

const KINDS: [ResourceKind; 9] = [
    ResourceKind::CpuAll,
    ResourceKind::Cpu1T,
    ResourceKind::Mem,
    ResourceKind::Commit,
    ResourceKind::MemBw,
    ResourceKind::Gpu,
    ResourceKind::Vram,
    ResourceKind::Disk,
    ResourceKind::Net,
];

/// The resource kind of a `label.score.*` or `label.role.*` metric, and whether it is the role.
pub fn resource_metric(metric: &str) -> Option<(ResourceKind, bool)> {
    let (rest, role) = match (
        metric.strip_prefix("label.score."),
        metric.strip_prefix("label.role."),
    ) {
        (Some(r), _) => (r, false),
        (_, Some(r)) => (r, true),
        _ => return None,
    };
    KINDS
        .into_iter()
        .find(|k| suffix(*k) == rest)
        .map(|k| (k, role))
}

/// The resources of a layout with the entity each is stored on.
pub fn bind(layout: &Layout, inv: &Inventory) -> Vec<(ResourceId, EntityKey)> {
    resources(inv)
        .into_iter()
        .filter_map(|r| Some((r, entity_of(layout, r)?)))
        .collect()
}

/// The entity a resource is stored on (the instance index read through the layout, which does not change
/// with the inventory).
pub fn entity_of(layout: &Layout, r: ResourceId) -> Option<EntityKey> {
    let i = usize::from(r.index);
    Some(match r.kind {
        ResourceKind::CpuAll | ResourceKind::Cpu1T => layout
            .package
            .clone()
            .unwrap_or_else(|| EntityKey::cpu_package(0)),
        ResourceKind::Mem | ResourceKind::Commit | ResourceKind::MemBw => EntityKey::memory(),
        ResourceKind::Gpu | ResourceKind::Vram => layout.gpus.get(i)?.clone(),
        ResourceKind::Disk => layout.disks.get(i)?.clone(),
        ResourceKind::Net => layout.nets.get(i)?.clone(),
    })
}

/// The resource kind of a stored kind code (`ResourceKind as u8`).
pub fn kind_of_code(code: u8) -> Option<ResourceKind> {
    KINDS.into_iter().find(|k| *k as u8 == code)
}

fn desc(metric: &str, entity: EntityKey) -> Option<SeriesDesc> {
    metrics::desc(metric, entity, SOURCE).ok()
}

const SYSTEM: [&str; 7] = [
    "label.state",
    "label.workload",
    "label.reason",
    "label.confidence",
    "label.headroom",
    "label.tags",
    "label.version",
];

/// The CPU_ALL run's reference clock (N3C-F01), on the entity of CPU_ALL.
pub const REFERENCE_METRIC: &str = "label.clock.reference";

/// The entity CPU_ALL is stored on, when it is bound.
fn cpu_all_entity(bound: &[(ResourceId, EntityKey)]) -> Option<&EntityKey> {
    bound
        .iter()
        .find(|(r, _)| r.kind == ResourceKind::CpuAll)
        .map(|(_, e)| e)
}

/// The label series of the bound resources: the system series, then score and role per resource, then the CPU_ALL
/// reference clock.
pub fn series(bound: &[(ResourceId, EntityKey)]) -> Vec<SeriesDesc> {
    let mut out: Vec<SeriesDesc> = SYSTEM
        .iter()
        .filter_map(|m| desc(m, EntityKey::system()))
        .collect();
    for (r, e) in bound {
        let s = suffix(r.kind);
        out.extend(desc(&format!("label.score.{s}"), e.clone()));
        out.extend(desc(&format!("label.role.{s}"), e.clone()));
    }
    if let Some(e) = cpu_all_entity(bound) {
        out.extend(desc(REFERENCE_METRIC, e.clone()));
    }
    out
}

fn key(metric: &str, entity: EntityKey) -> Option<SeriesKey> {
    desc(metric, entity).map(|d| d.key)
}

/// The values of the label series for one label (SI units; `None` where the label has no value). Nothing for a
/// second without a label ([`TickLabel::is_labelled`], LV-03): it is stored as a tick without label values, which
/// readers take as unlabelled, as a second the online classifier dropped.
pub fn values(
    label: &TickLabel,
    bound: &[(ResourceId, EntityKey)],
) -> Vec<(SeriesKey, Option<f64>)> {
    if !label.is_labelled() {
        return Vec::new();
    }
    let sys = EntityKey::system;
    let mut out = Vec::with_capacity(SYSTEM.len() + 2 * bound.len());
    let mut put = |metric: &str, entity: EntityKey, v: Option<f64>| {
        if let Some(k) = key(metric, entity) {
            out.push((k, v.filter(|v| v.is_finite())));
        }
    };
    put("label.state", sys(), Some(f64::from(label.state.code())));
    put(
        "label.workload",
        sys(),
        label.workload.map(|w| f64::from(w.code())),
    );
    put(
        "label.reason",
        sys(),
        label.reason.map(|r| f64::from(r.code())),
    );
    put(
        "label.confidence",
        sys(),
        Some(label.confidence.clamp(0.0, 1.0)),
    );
    put("label.headroom", sys(), label.headroom);
    put("label.tags", sys(), Some(label.tags.bits() as f64));
    put("label.version", sys(), Some(f64::from(CLASSIFIER_VERSION)));
    for (r, e) in bound {
        let s = suffix(r.kind);
        let role = if label.dominant == Some(*r) {
            Role::Dominant
        } else if !label.is_on(*r) {
            Role::Off
        } else if label
            .marks
            .iter()
            .any(|(id, m)| id == r && m.excludes(&label.on))
        {
            Role::Excluded
        } else {
            Role::On
        };
        put(
            &format!("label.score.{s}"),
            e.clone(),
            label.smoothed_of(*r),
        );
        put(
            &format!("label.role.{s}"),
            e.clone(),
            Some(f64::from(role as u8)),
        );
    }
    if let Some(e) = cpu_all_entity(bound) {
        put(
            REFERENCE_METRIC,
            e.clone(),
            label.reference_mhz.map(|mhz| mhz * 1e6),
        );
    }
    out
}

/// One resource of a stored second.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredResource {
    pub kind: ResourceKind,
    pub entity: EntityKey,
    pub score: Option<f64>,
    pub role: Option<Role>,
}

/// A stored per-second record, read back from the label series.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredLabel {
    pub t: Timestamp,
    pub state: Option<State>,
    pub workload: Option<Workload>,
    pub reason: Option<LabelReason>,
    pub confidence: Option<f64>,
    pub headroom: Option<f64>,
    pub tags: Tags,
    pub version: Option<u32>,
    /// Resources in kind order, then entity order.
    pub resources: Vec<StoredResource>,
    /// The reference clock of the CPU_ALL run, MHz (`label.clock.reference`; `None` outside a run, in its first
    /// 10 s, and in labels written before the series existed).
    pub reference_mhz: Option<f64>,
}

impl StoredLabel {
    /// Rebuilds a record from the values of the label series at one tick (metric, entity, value).
    pub fn from_values<'a>(
        t: Timestamp,
        values: impl IntoIterator<Item = (&'a str, &'a EntityKey, Option<f64>)>,
    ) -> StoredLabel {
        let code = |v: Option<f64>| {
            v.filter(|x| x.is_finite() && *x >= 0.0 && *x <= f64::from(u8::MAX))
                .map(|x| x.round() as u8)
        };
        let mut out = StoredLabel {
            t,
            state: None,
            workload: None,
            reason: None,
            confidence: None,
            headroom: None,
            tags: Tags::EMPTY,
            version: None,
            resources: Vec::new(),
            reference_mhz: None,
        };
        for (metric, entity, v) in values {
            match metric {
                REFERENCE_METRIC => {
                    out.reference_mhz = crate::signals::clock_mhz(v.map(|hz| hz / 1e6));
                }
                "label.state" => out.state = code(v).and_then(State::from_code),
                "label.workload" => out.workload = code(v).and_then(Workload::from_code),
                "label.reason" => out.reason = code(v).and_then(LabelReason::from_code),
                "label.confidence" => out.confidence = v,
                "label.headroom" => out.headroom = v,
                "label.tags" => {
                    out.tags = Tags::from_bits(
                        v.filter(|x| x.is_finite() && *x >= 0.0)
                            .map_or(0, |x| x.round() as u64),
                    );
                }
                "label.version" => out.version = v.filter(|x| *x >= 0.0).map(|x| x.round() as u32),
                m => {
                    let Some((kind, role)) = resource_metric(m) else {
                        continue;
                    };
                    let slot = match out
                        .resources
                        .iter()
                        .position(|r| r.kind == kind && &r.entity == entity)
                    {
                        Some(i) => i,
                        None => {
                            out.resources.push(StoredResource {
                                kind,
                                entity: entity.clone(),
                                score: None,
                                role: None,
                            });
                            out.resources.len() - 1
                        }
                    };
                    if let Some(r) = out.resources.get_mut(slot) {
                        if role {
                            r.role = code(v).and_then(Role::from_code);
                        } else {
                            r.score = v;
                        }
                    }
                }
            }
        }
        out.resources
            .sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.entity.cmp(&b.entity)));
        out
    }

    /// The dominant resource, if any.
    pub fn dominant(&self) -> Option<&StoredResource> {
        self.resources
            .iter()
            .find(|r| r.role == Some(Role::Dominant))
    }

    /// The resources that are ON (dominant and excluded included).
    pub fn on(&self) -> impl Iterator<Item = &StoredResource> {
        self.resources
            .iter()
            .filter(|r| matches!(r.role, Some(Role::On | Role::Excluded | Role::Dominant)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::label::{Mark, Tag};
    use crate::mapper::MachineFacts;
    use crate::synth;

    fn bound() -> Vec<(ResourceId, EntityKey)> {
        let keys: Vec<SeriesKey> = synth::reference_series()
            .into_iter()
            .map(|d| d.key)
            .collect();
        let layout = Layout::new(
            keys.iter()
                .enumerate()
                .map(|(i, k)| (perfy_model::identity::SeriesId(i as u32), k)),
        );
        let inv = layout.inventory(&MachineFacts::from_items(&synth::reference_facts()));
        bind(&layout, &inv)
    }

    #[test]
    fn every_label_series_is_in_the_catalogue() {
        let b = bound();
        let s = series(&b);
        assert_eq!(
            s.len(),
            SYSTEM.len() + 2 * b.len() + 1,
            "and the CPU_ALL reference clock"
        );
        for d in &s {
            assert!(metrics::check(d).is_ok(), "{:?}", d.key);
        }
        // The reference machine: 5 single resources, GPU and VRAM of the dGPU (the iGPU is not scored), 2 disks,
        // 2 interfaces.
        assert_eq!(b.len(), 11);
    }

    #[test]
    fn a_label_round_trips_through_its_series() {
        let b = bound();
        let gpu = ResourceId::gpu(0);
        let vram = ResourceId::vram(0);
        let mut tags = Tags::EMPTY;
        tags.insert(Tag::Spill);
        tags.insert(Tag::Stutter);
        let label = TickLabel {
            t: Timestamp::from_secs(100),
            state: State::Limited,
            dominant: Some(vram),
            on: vec![gpu, vram],
            smoothed: vec![(gpu, 0.8), (vram, 0.95), (ResourceId::CPU_ALL, 0.1)],
            tags,
            confidence: 0.82,
            reason: Some(LabelReason::Suppressed),
            workload: Some(Workload::Game),
            headroom: None,
            marks: vec![(gpu, Mark::CausedBy(vram))],
            top: Vec::new(),
            reference_mhz: None,
            game: None,
        };
        let v = values(&label, &b);
        let stored = StoredLabel::from_values(
            label.t,
            v.iter().map(|(k, x)| (k.metric.as_str(), &k.entity, *x)),
        );
        assert_eq!(stored.state, Some(State::Limited));
        assert_eq!(stored.workload, Some(Workload::Game));
        assert_eq!(stored.reason, Some(LabelReason::Suppressed));
        assert_eq!(stored.tags, tags);
        assert_eq!(stored.version, Some(CLASSIFIER_VERSION));
        assert_eq!(stored.headroom, None);
        assert_eq!(stored.reference_mhz, None, "no CPU_ALL run");
        let d = stored.dominant().expect("dominant");
        assert_eq!((d.kind, d.score), (ResourceKind::Vram, Some(0.95)));
        let roles: Vec<(ResourceKind, Option<Role>)> = stored
            .resources
            .iter()
            .filter(|r| r.kind == ResourceKind::Gpu || r.kind == ResourceKind::CpuAll)
            .map(|r| (r.kind, r.role))
            .collect();
        assert_eq!(
            roles,
            [
                (ResourceKind::CpuAll, Some(Role::Off)),
                (ResourceKind::Gpu, Some(Role::Excluded))
            ]
        );
        assert_eq!(stored.on().count(), 2);
    }

    /// AI-D4: the highest tag codes (31-37) survive the `label.tags` series at its stored resolution.
    #[test]
    fn every_tag_survives_the_stored_label_tags_series() {
        let b = bound();
        let mut tags = Tags::EMPTY;
        for &t in Tag::all() {
            tags.insert(t);
        }
        let label = TickLabel {
            t: Timestamp::from_secs(7),
            state: State::Limited,
            dominant: None,
            on: Vec::new(),
            smoothed: Vec::new(),
            tags,
            confidence: 0.5,
            reason: None,
            workload: None,
            headroom: None,
            marks: Vec::new(),
            top: Vec::new(),
            reference_mhz: None,
            game: None,
        };
        let spec = metrics::spec("label.tags", SOURCE).expect("label.tags");
        let res = perfy_model::units::Resolution::new(spec.resolution).expect("resolution");
        let stored: Vec<(SeriesKey, Option<f64>)> = values(&label, &b)
            .into_iter()
            .filter(|(k, _)| k.metric.as_str() == "label.tags")
            .map(|(k, v)| {
                let q = v.and_then(|v| match res.quantize(v) {
                    perfy_model::units::Quantized::Value(q) => Some(res.dequantize(q)),
                    _ => None,
                });
                (k, q)
            })
            .collect();
        let back = StoredLabel::from_values(
            label.t,
            stored
                .iter()
                .map(|(k, x)| (k.metric.as_str(), &k.entity, *x)),
        );
        assert_eq!(back.tags, tags);
    }

    /// N3C-F01: the reference clock is stored on the CPU package, and every median of readings stored at 1 MHz (a
    /// whole or half MHz) comes back exactly at the series' resolution, so a recompute that takes the stored
    /// reference gives the online tags.
    #[test]
    fn the_reference_clock_survives_its_series_exactly() {
        let b = bound();
        let spec = metrics::spec(REFERENCE_METRIC, SOURCE).expect("label.clock.reference");
        let res = perfy_model::units::Resolution::new(spec.resolution).expect("resolution");
        for half_mhz in 800..=20_000 {
            let mhz = f64::from(half_mhz) / 2.0;
            let label = TickLabel {
                t: Timestamp::from_secs(9),
                state: State::Limited,
                dominant: Some(ResourceId::CPU_ALL),
                on: vec![ResourceId::CPU_ALL],
                smoothed: vec![(ResourceId::CPU_ALL, 0.9)],
                tags: Tags::EMPTY,
                confidence: 0.9,
                reason: None,
                workload: Some(Workload::Build),
                headroom: None,
                marks: Vec::new(),
                top: Vec::new(),
                reference_mhz: Some(mhz),
                game: None,
            };
            let stored: Vec<(SeriesKey, Option<f64>)> = values(&label, &b)
                .into_iter()
                .map(|(k, v)| {
                    let q = v.and_then(|v| match res.quantize(v) {
                        perfy_model::units::Quantized::Value(q) => Some(res.dequantize(q)),
                        _ => None,
                    });
                    (k, q)
                })
                .collect();
            let entity = stored
                .iter()
                .find(|(k, _)| k.metric.as_str() == REFERENCE_METRIC)
                .map(|(k, _)| k.entity.clone());
            assert_eq!(entity, Some(EntityKey::cpu_package(0)));
            let back = StoredLabel::from_values(
                label.t,
                stored
                    .iter()
                    .filter(|(k, _)| k.metric.as_str() == REFERENCE_METRIC)
                    .map(|(k, x)| (k.metric.as_str(), &k.entity, *x)),
            );
            assert_eq!(back.reference_mhz, Some(mhz));
        }
    }

    /// N3C-F14 (BC-1506): the stored form of analytics.md §11.1 names the current classifier version (it stopped at
    /// 5 while the code was at 6).
    #[test]
    fn the_design_names_the_current_classifier_version() {
        let doc = include_str!("../../../docs/design/analytics.md");
        let line =
            format!("`perfy_analyze::record::CLASSIFIER_VERSION`, {CLASSIFIER_VERSION} since ");
        assert!(
            doc.contains(&line),
            "analytics.md §11.1 does not start its version list with {CLASSIFIER_VERSION}"
        );
    }

    #[test]
    fn resource_metrics_name_their_kind() {
        assert_eq!(
            resource_metric("label.score.mem_bw"),
            Some((ResourceKind::MemBw, false))
        );
        assert_eq!(
            resource_metric("label.role.net"),
            Some((ResourceKind::Net, true))
        );
        assert_eq!(resource_metric("label.state"), None);
        assert_eq!(resource_metric("label.score.nope"), None);
    }
}
