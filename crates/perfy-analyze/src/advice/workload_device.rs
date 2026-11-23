//! The device a workload or cross-workload item is about (D-18, DEC-246, item 396): one evidence line per device, with
//! the source `telemetry device` ([`DEVICE`]) and the resource as the classifier names it: `GPU 1002:7550` for a
//! graphics card (its PCI vendor and device ids) or `DISK WDC WD60EZAZ` for a drive (its model). Neither is a serial
//! number or another identifier of the machine. The window's decline fingerprint takes these lines
//! (`pages::advice::decline` in the `perfy` crate), so that an item declined for one graphics card or drive comes back
//! by itself when it concerns another; the evidence lists show them as "Device". A child of `workload_rules`, as
//! `workload_gpu` is.
//!
//! - A graphics card ([`About::Card`]): the GPU items (GAME.gpu, GAME.gpupower, VR.gpu, VR.encoder, VR.gpupower,
//!   AI.bandwidth, RENDER.gpu) take the GPU with the most limiting (dominant) seconds in the workload's time, else the
//!   most ON seconds; the VRAM items (GAME.vram, AI.vram, AI.vramtaken, AI.kvgrowth, RENDER.vram) the GPU whose VRAM
//!   had the most ON seconds, else the most limiting seconds; each falls back on the other kind. One card: on a PC with
//!   an integrated and a discrete GPU, the seconds of the one that did the work outweigh the other's.
//! - Drives ([`About::Drives`]): GAME.disk the hard disks it names (those that limited the game), else the hard disks
//!   of the game's sessions and disk episodes; X.nvme the NVMe drives whose thermal-throttling episodes it counts; X.hdd
//!   the hard disks whose write-slowdown episodes it counts. At most [`MAX_DEVICES`], in name order.
//! - Every other item has no device line: its finding is about the processor, the memory, the display (GAME.display
//!   and GAME.vsync cite the display's inventory keys, which the fingerprint already covers), the network (whose
//!   resource is only its kind, Wi-Fi or wired) or a setting, or about the choice between two GPUs (AI.wronggpu).
//!
//! The lines follow the cause and when lines (DEC-206), before the rule's own evidence, so that the wire's evidence cap
//! (`perfy_wire::advice::MAX_EVIDENCE`) never cuts them. A resource without a name gives no line.

use super::super::Source;
use super::*;

/// The series name of the device lines (their source reads `telemetry device`).
pub const DEVICE: &str = "device";

/// Devices named at most per item.
pub const MAX_DEVICES: usize = 4;

/// What device an item is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum About {
    /// No one device.
    Nothing,
    /// A graphics card, read first from the resources of this kind (GPU or VRAM).
    Card(ResourceKind),
    /// The drives of a disk item.
    Drives,
}

/// The device each rule's item is about; every rule is listed, so that a new rule states its own.
pub(super) fn about(rule: RuleKey) -> About {
    match rule {
        RuleKey::GameGpu
        | RuleKey::GameGpuPower
        | RuleKey::VrGpu
        | RuleKey::VrEncoder
        | RuleKey::VrGpuPower
        | RuleKey::AiBandwidth
        | RuleKey::RenderGpu => About::Card(ResourceKind::Gpu),
        RuleKey::GameVram
        | RuleKey::AiVram
        | RuleKey::AiVramTaken
        | RuleKey::AiKvGrowth
        | RuleKey::RenderVram => About::Card(ResourceKind::Vram),
        RuleKey::GameDisk | RuleKey::CrossNvme | RuleKey::CrossHdd => About::Drives,
        RuleKey::GameDisplay
        | RuleKey::GameVsync
        | RuleKey::GameCpu1t
        | RuleKey::GameEcores
        | RuleKey::VrAirLink
        | RuleKey::BuildDefender
        | RuleKey::BuildLink
        | RuleKey::BuildCpu
        | RuleKey::BuildVmCap
        | RuleKey::AiMemBw
        | RuleKey::AiWrongGpu
        | RuleKey::AiCpuSplit
        | RuleKey::CrossMemory
        | RuleKey::CrossCommit
        | RuleKey::CrossCooling
        | RuleKey::CrossNetwork
        | RuleKey::CrossPower
        | RuleKey::CrossVrm
        | RuleKey::RenderCpu => About::Nothing,
        // Item 411: cross-workload items, whose time is no one workload's, so no card is read from it.
        RuleKey::CrossGpuCooling | RuleKey::CrossPcie => About::Nothing,
    }
}

/// The name of the resource of kind `k` with the most seconds in `list`; ties go to the first name in order.
fn busiest(list: &[(ResourceRef, u64)], k: ResourceKind) -> Option<&str> {
    list.iter()
        .filter(|(r, n)| r.kind == k && *n > 0 && !r.name.is_empty())
        .max_by(|x, y| x.1.cmp(&y.1).then_with(|| y.0.name.cmp(&x.0.name)))
        .map(|(r, _)| r.name.as_str())
}

/// The graphics card of a GPU or VRAM item ([`About::Card`]): its `GPU <vendor:device>` name.
fn card(a: &Agg, first: ResourceKind) -> Option<String> {
    let name = card_device(a, first)?;
    Some(resource_text(&ResourceRef::new(ResourceKind::Gpu, name)))
}

/// REL-F07 (BC-3150): the device id (`1002:7550`, the resource's name) of the graphics card a GPU or VRAM item of a
/// workload is about, the card its device line names ([`card`]): read first from the resources of `first`, as
/// [`about`] gives it. The items size and estimate against this card, not the inventory's first discrete GPU.
pub(super) fn card_device(a: &Agg, first: ResourceKind) -> Option<&str> {
    let order = if first == ResourceKind::Vram {
        [
            (&a.on, ResourceKind::Vram),
            (&a.dominant, ResourceKind::Vram),
            (&a.dominant, ResourceKind::Gpu),
            (&a.on, ResourceKind::Gpu),
        ]
    } else {
        [
            (&a.dominant, ResourceKind::Gpu),
            (&a.on, ResourceKind::Gpu),
            (&a.on, ResourceKind::Vram),
            (&a.dominant, ResourceKind::Vram),
        ]
    };
    order.iter().find_map(|(list, k)| busiest(list, *k))
}

/// BC-3150: the vendor that names a vendor-specific step of a workload's item (GAME.gpu's upscaler, GAME.gpupower's
/// setting, RENDER.cpu's video encoder): the vendor of the card the workload's time used ([`card_device`], read first
/// from the resources of `first`); `None` for a card of another vendor or an unreadable id (the generic text). Only
/// when the workload's time names no card, the primary GPU's vendor (PG-10, [`crate::advice::rules::gpu_vendor`]).
/// With two cards of different vendors, the primary GPU named the upscaler of a card that did not run the game.
pub(super) fn card_vendor(
    ctx: &Ctx<'_>,
    a: &Agg,
    first: ResourceKind,
) -> Option<crate::advice::rules::GpuVendor> {
    match card_device(a, first) {
        Some(device) => crate::advice::rules::GpuVendor::of_device(device),
        None => crate::advice::rules::gpu_vendor(ctx.inv()),
    }
}

/// The drives of a disk item ([`About::Drives`]), as `DISK <model>`, in name order, at most [`MAX_DEVICES`].
fn drives(ctx: &Ctx<'_>, rule: RuleKey, of: Option<(Workload, &Agg)>) -> Vec<String> {
    let t = ctx.inputs.telemetry;
    let mut names: BTreeSet<&str> = BTreeSet::new();
    match (rule, of) {
        (RuleKey::GameDisk, Some((w, a))) => {
            // The hard disks the summary names; else those of the game's sessions and disk episodes (the item also
            // fires on stutter while loading from a hard disk that limited no second of the rollups).
            names.extend(
                a.dominant
                    .iter()
                    .filter(|(r, _)| hdd(r))
                    .map(|(r, _)| r.name.as_str()),
            );
            names.remove("");
            if names.is_empty() {
                let sessions = ctx.sessions(w);
                names.extend(
                    sessions
                        .iter()
                        .flat_map(|s| s.limiters.iter())
                        .filter(|(r, n)| hdd(r) && *n > 0)
                        .map(|(r, _)| r.name.as_str()),
                );
                names.extend(
                    t.episodes
                        .iter()
                        .filter(|e| hdd(&e.resource) && e.workload == Some(w))
                        .map(|e| e.resource.name.as_str()),
                );
                names.remove("");
            }
        }
        (RuleKey::CrossNvme, _) => names.extend(
            t.episodes
                .iter()
                .filter(|e| nvme_throttled(e))
                .map(|e| e.resource.name.as_str()),
        ),
        (RuleKey::CrossHdd, _) => names.extend(
            t.episodes
                .iter()
                .filter(|e| hdd_slowed(e))
                .map(|e| e.resource.name.as_str()),
        ),
        _ => {}
    }
    names
        .into_iter()
        .filter(|n| !n.is_empty())
        .take(MAX_DEVICES)
        .map(|n| resource_text(&ResourceRef::new(ResourceKind::Disk, n)))
        .collect()
}

/// Whether an evidence line is a device line.
pub fn is_device(e: &Evidence) -> bool {
    matches!(&e.source, Source::Telemetry(s) if s == DEVICE)
}

/// Gives each item the device lines of the device it is about ([`about`]), after its cause and when lines: `of` is the
/// workload and its time for a workload's items, `None` for the cross-workload items.
pub(super) fn identify(ctx: &Ctx<'_>, of: Option<(Workload, &Agg)>, items: &mut [TelemetryItem]) {
    for item in items {
        let devices = match about(item.rule) {
            About::Nothing => Vec::new(),
            About::Card(first) => of.and_then(|(_, a)| card(a, first)).into_iter().collect(),
            About::Drives => drives(ctx, item.rule, of),
        };
        item.evidence.retain(|e| !is_device(e));
        if devices.is_empty() {
            continue;
        }
        let at = item
            .evidence
            .iter()
            .take_while(|e| matches!(e.source, Source::Cause | Source::When))
            .count();
        let rest = item.evidence.split_off(at);
        item.evidence
            .extend(devices.into_iter().map(|d| Evidence::telemetry(DEVICE, d)));
        item.evidence.extend(rest);
    }
}

#[cfg(test)]
#[path = "workload_device_tests.rs"]
mod tests;
