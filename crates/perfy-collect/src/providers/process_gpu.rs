//! Per-process GPU engine use for the process provider (docs/design/sensors.md sections 4.2 and 5.2, M8.12).
//!
//! PDH `GPU Engine(*)\Utilization Percentage` names its instances
//! `pid_<pid>_luid_0x<High>_0x<Low>_phys_<idx>_eng_<ordinal>_engtype_<name>` (the grammar of
//! [`super::gpu::parse_engine_instance`]); the values are the share of that engine's time used by that process
//! over the interval since the previous collection. The process provider reads the collection of its tick
//! through [`super::gpu_engine`], which the GPU provider reads too (item 259: one collection per tick; the query
//! is provider-free, the `GPU Engine` object loads no Perflib provider DLL, `perfy_win::pdh::PROVIDER_FREE_OBJECTS`)
//! right before its class-5 snapshot. The process provider is called before the GPU provider on the fast lane, so
//! it is the one that collects, and a PID of this collection is joined to the instance of that PID in the
//! same snapshot, which gives it its CreateTime ((PID, CreateTime) is the process key). A PID reused between
//! the two calls is not caught; PDH reports the reused instance name as a counter that went backwards, which
//! is not a valid value.
//!
//! Instance names are untrusted text: a name longer than [`MAX_ENGINE_NAME_BYTES`] or outside the grammar is
//! skipped and counted, at most [`MAX_PROCESSES`] PIDs are kept per collection (the rest are counted), values
//! that are not finite are skipped and values are clamped to 0-1.
//!
//! Adapters: only hardware render adapters count (the D3DKMT filter of [`super::gpu::inventory`]): the Meta
//! virtual monitor aliases the RX 9070's data, the Microsoft Basic Render Driver is a CPU renderer, and a
//! compute-only adapter (an NPU) is no GPU, so its `Compute` engine never becomes a process's GPU compute use
//! (NPU-EXCLUDE; its LUID is known and ignored). A LUID
//! that is not known re-enumerates the adapters at most every [`super::gpu::REINVENTORY_TICKS`] collections;
//! LUIDs still unknown afterwards are ignored. Per class, a process's value is its busiest engine of that class
//! over the hardware adapters (the adapter rule of section 5.2 applied to one process), so an alias of the same
//! engine is never added twice.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::gpu::{self, EngineClass, REINVENTORY_TICKS};
use super::gpu_engine::{EngineReader, Read};
use super::gpu_settle::{Gate, SLOW_INVENTORY};
use perfy_model::process::GpuUse;
use perfy_win::pdh;
use std::collections::HashMap;

/// The counter read per engine instance.
pub const ENGINE_PATH: &str = super::gpu_engine::ENGINE_PATH;
/// Longest engine instance name accepted, in UTF-8 bytes (the longest seen here is about 80).
pub const MAX_ENGINE_NAME_BYTES: usize = 256;
/// Most PIDs kept from one collection (about 470-900 engine instances and 60-120 PIDs are seen here).
pub const MAX_PROCESSES: usize = 4096;

/// GPU use per PID of one collection. A PID absent from the map has no engine instance: it used no GPU. A
/// PID mapped to `None` has instances, none with a valid value (its first collection).
pub type ByPid = HashMap<u32, Option<GpuUse>>;

/// What one collection left out, for diagnostics and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Names longer than [`MAX_ENGINE_NAME_BYTES`] or outside the grammar.
    pub names: u64,
    /// Items of PIDs beyond [`MAX_PROCESSES`].
    pub processes: u64,
}

/// Which LUIDs are hardware render adapters.
pub trait AdapterFilter {
    /// `Some(true)` for a hardware render adapter, `Some(false)` for an adapter known to be something else,
    /// `None` for a LUID not seen yet.
    fn is_hardware(&self, luid: u64) -> Option<bool>;
}

/// Aggregates one `GPU Engine` array per PID: per class, the busiest engine of the class over hardware
/// adapters (physical adapter 0). Returns the map, the LUIDs not known to `filter`, and what was skipped.
pub fn aggregate(items: &pdh::Samples, filter: &dyn AdapterFilter) -> (ByPid, Vec<u64>, Skipped) {
    let mut out: ByPid = HashMap::new();
    let mut unknown: Vec<u64> = Vec::new();
    let mut skipped = Skipped::default();
    for item in items {
        let parsed = (item.instance.len() <= MAX_ENGINE_NAME_BYTES)
            .then(|| gpu::parse_engine_name(item.instance))
            .flatten();
        let Some(inst) = parsed else {
            skipped.names = skipped.names.saturating_add(1);
            continue;
        };
        if inst.phys != 0 {
            continue;
        }
        match filter.is_hardware(inst.luid) {
            Some(true) => {}
            Some(false) => continue,
            None => {
                if !unknown.contains(&inst.luid) {
                    unknown.push(inst.luid);
                }
                continue;
            }
        }
        if !out.contains_key(&inst.pid) && out.len() >= MAX_PROCESSES {
            skipped.processes = skipped.processes.saturating_add(1);
            continue;
        }
        let entry = out.entry(inst.pid).or_insert(None);
        if !(item.is_valid() && item.value.is_finite()) {
            continue;
        }
        let v = (item.value / 100.0).clamp(0.0, 1.0);
        let use_ = entry.get_or_insert_with(GpuUse::default);
        match EngineClass::classify(inst.engtype) {
            EngineClass::ThreeD => use_.util_3d = use_.util_3d.max(v),
            EngineClass::Compute => use_.util_compute = use_.util_compute.max(v),
            EngineClass::VideoCodec => use_.util_video_codec = use_.util_video_codec.max(v),
            EngineClass::Copy | EngineClass::Other => {}
        }
    }
    (out, unknown, skipped)
}

/// The hardware render adapters by LUID, refreshed at start, after a device change and (rate-limited) when an
/// unknown LUID appears.
#[derive(Debug, Default)]
struct Adapters {
    hardware: Vec<u64>,
    ignored: Vec<u64>,
    since_inventory: u32,
    /// A device change came while no enumeration could be made (a settle time of the D3DKMT calls, item 261):
    /// the adapters are taken again once it is over.
    stale: bool,
}

impl AdapterFilter for Adapters {
    fn is_hardware(&self, luid: u64) -> Option<bool> {
        if self.hardware.contains(&luid) {
            Some(true)
        } else if self.ignored.contains(&luid) {
            Some(false)
        } else {
            None
        }
    }
}

impl Adapters {
    /// The adapters of one enumeration at the start, through the settle gate (item 261): during a settle time, or
    /// after an enumeration that failed or was slow, they are taken by the first collection after it.
    fn load() -> Adapters {
        Adapters::load_from(gpu::inventory_gated())
    }

    /// [`Adapters::load`] with what the enumeration through the gate gave (tests give one that is not made).
    fn load_from(taken: Option<Result<gpu::Inventory, perfy_win::Error>>) -> Adapters {
        let mut a = Adapters::default();
        a.stale = !a.refresh_from(taken);
        a
    }

    /// Enumerates the adapters again. False when no enumeration was made, because a settle time of the D3DKMT
    /// calls runs ([`super::gpu_settle`], item 261), or when it failed: the lists stay as they are and the
    /// caller asks again.
    fn refresh(&mut self) -> bool {
        self.refresh_from(Gate::global().call(SLOW_INVENTORY, gpu::inventory))
    }

    /// Applies what an enumeration through the gate gave (`None`: none was made). An attempt, even one that
    /// failed, counts for the rate limit; only one that succeeded takes the adapters and a device change.
    fn refresh_from(&mut self, taken: Option<Result<gpu::Inventory, perfy_win::Error>>) -> bool {
        let Some(taken) = taken else {
            return false;
        };
        self.since_inventory = 0;
        let Ok(inv) = taken else {
            return false;
        };
        self.stale = false;
        self.adopt(&inv);
        true
    }

    /// The GPUs of an inventory, and the LUIDs of every other adapter, compute-only ones included (NPU-EXCLUDE: an
    /// NPU's engines join no process's GPU use, and its LUID is known, so it asks for no re-enumeration).
    fn adopt(&mut self, inv: &gpu::Inventory) {
        self.hardware = inv.gpus.iter().map(|g| g.luid).collect();
        self.ignored = inv.non_gpu_luids();
    }

    /// After a collection: re-enumerates when unknown LUIDs appeared and the rate limit allows it, or when a
    /// device change is still to be taken; LUIDs still unknown after an enumeration are ignored from then on.
    fn learn(&mut self, unknown: &[u64]) {
        self.learn_with(unknown, Adapters::refresh);
    }

    /// [`Adapters::learn`] with the enumeration given (tests give one that is not made).
    fn learn_with(&mut self, unknown: &[u64], refresh: impl FnOnce(&mut Adapters) -> bool) {
        self.since_inventory = self.since_inventory.saturating_add(1);
        let due = self.stale || (!unknown.is_empty() && self.since_inventory >= REINVENTORY_TICKS);
        // Without an enumeration that succeeded nothing was learnt about the unknown LUIDs: they stay unknown.
        if !due || !refresh(self) {
            return;
        }
        for &luid in unknown {
            if self.is_hardware(luid).is_none() {
                self.ignored.push(luid);
            }
        }
    }
}

/// The process provider's reader of the `GPU Engine` counter.
pub struct ProcessGpu {
    engines: EngineReader,
    adapters: Adapters,
    /// False until the first collection after construction or resume: the counter is a rate (BC-02).
    primed: bool,
    skipped: Skipped,
}

impl ProcessGpu {
    /// `None` when PDH cannot open the counter (the process rows then carry no GPU data).
    pub fn new() -> Option<ProcessGpu> {
        Some(ProcessGpu::with_reader(EngineReader::shared().ok()?))
    }

    /// The reader over `engines` (the process's shared collection in [`ProcessGpu::new`]; a private one in a
    /// measurement that compares both).
    pub(crate) fn with_reader(engines: EngineReader) -> ProcessGpu {
        ProcessGpu {
            engines,
            adapters: Adapters::load(),
            primed: false,
            skipped: Skipped::default(),
        }
    }

    /// The GPU use per PID over the interval since the previous collection of the counter (the collection of
    /// this tick, made here or by the GPU provider), or `None` for the first collection after construction or
    /// resume, when PDH fails, and when another thread holds the collection.
    pub fn sample(&mut self) -> Option<ByPid> {
        let items = match self.engines.read() {
            Read::Failed | Read::Busy => return None,
            Read::Baseline => {
                self.primed = true;
                return None;
            }
            Read::Engines(items) => items,
        };
        if !self.primed {
            self.primed = true;
            return None;
        }
        let (by_pid, unknown, skipped) = aggregate(&items, &self.adapters);
        self.adapters.learn(&unknown);
        self.skipped.names = self.skipped.names.saturating_add(skipped.names);
        self.skipped.processes = self.skipped.processes.saturating_add(skipped.processes);
        Some(by_pid)
    }

    /// The next collection is a baseline again (resume).
    pub fn reset(&mut self) {
        self.primed = false;
    }

    /// Adapters may have changed (device change): they are enumerated again, now or, during a settle time of
    /// the D3DKMT calls, after it (with the first collection that follows it).
    pub fn reload_adapters(&mut self) {
        self.adapters.stale = !self.adapters.refresh();
        self.primed = false;
    }

    /// Items skipped since construction.
    pub fn skipped(&self) -> Skipped {
        self.skipped
    }
}

/// The GPU use of the process with `pid` from one collection: `None` without a collection; zero when the
/// collection has no engine instance of that PID.
pub fn of_pid(by_pid: Option<&ByPid>, pid: u64) -> Option<GpuUse> {
    let map = by_pid?;
    match u32::try_from(pid).ok().and_then(|p| map.get(&p)) {
        Some(found) => *found,
        None => Some(GpuUse::default()),
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    const VALID: u32 = 0; // PDH_CSTATUS_VALID_DATA
    const INVALID: u32 = 0xC000_0BBA; // PDH_CSTATUS_INVALID_DATA
    const DGPU: u32 = 0xD1A2;
    const IGPU: u32 = 0xE001;
    const VIRTUAL: u32 = 0xF00F;

    struct Fixed;

    impl AdapterFilter for Fixed {
        fn is_hardware(&self, luid: u64) -> Option<bool> {
            match u32::try_from(luid).ok()? {
                DGPU | IGPU => Some(true),
                VIRTUAL => Some(false),
                _ => None,
            }
        }
    }

    fn samples(items: &[pdh::Sample]) -> pdh::Samples {
        items.iter().cloned().collect()
    }

    fn item(pid: u32, luid: u32, eng: u32, engtype: &str, value: f64) -> pdh::Sample {
        pdh::Sample {
            instance: format!(
                "pid_{pid}_luid_0x00000000_0x{luid:08X}_phys_0_eng_{eng}_engtype_{engtype}"
            ),
            value,
            status: VALID,
        }
    }

    fn use_(util_3d: f64, util_compute: f64, util_video_codec: f64) -> Option<GpuUse> {
        Some(GpuUse {
            util_3d,
            util_compute,
            util_video_codec,
        })
    }

    #[test]
    fn each_class_is_the_busiest_engine_of_the_process() {
        let items = [
            item(100, DGPU, 0, "3D", 40.0),
            item(100, DGPU, 1, "High Priority 3D", 55.0),
            item(100, DGPU, 4, "Compute 0", 10.0),
            item(100, DGPU, 8, "Video Decode 1", 3.0),
            item(100, DGPU, 9, "Video Codec 0", 7.0),
            item(100, DGPU, 2, "Copy", 90.0),
        ];
        let (m, unknown, skipped) = aggregate(&samples(&items), &Fixed);
        assert_eq!(m.get(&100), Some(&use_(0.55, 0.10, 0.07)));
        assert!(unknown.is_empty());
        assert_eq!(skipped, Skipped::default());
    }

    #[test]
    fn the_busiest_adapter_wins_and_aliases_are_not_added() {
        let items = [
            item(7, DGPU, 0, "3D", 30.0),
            item(7, IGPU, 0, "3D", 20.0),
            item(7, VIRTUAL, 0, "3D", 30.0),
        ];
        let (m, unknown, _) = aggregate(&samples(&items), &Fixed);
        assert_eq!(m.get(&7), Some(&use_(0.30, 0.0, 0.0)));
        assert!(
            unknown.is_empty(),
            "a known non-hardware LUID is not unknown"
        );
    }

    #[test]
    fn unknown_luids_are_reported_once_and_not_counted() {
        let items = [
            item(7, 0x1234, 0, "3D", 80.0),
            item(8, 0x1234, 1, "3D", 80.0),
        ];
        let (m, unknown, _) = aggregate(&samples(&items), &Fixed);
        assert!(m.is_empty());
        assert_eq!(unknown, [0x1234]);
    }

    fn inventory_ignoring(luids: &[u64]) -> gpu::Inventory {
        gpu::Inventory {
            gpus: Vec::new(),
            compute: Vec::new(),
            ignored_luids: luids.to_vec(),
        }
    }

    /// Item 261: while a settle time of the D3DKMT calls runs no enumeration is made, so nothing is learnt about
    /// an unknown LUID: it stays unknown, and is not put on the ignore list for good.
    #[test]
    fn an_unknown_luid_is_not_ignored_when_no_enumeration_could_be_made() {
        let mut a = Adapters {
            since_inventory: REINVENTORY_TICKS,
            ..Adapters::default()
        };
        a.learn_with(&[0x1234], |a| a.refresh_from(None));
        assert_eq!(a.is_hardware(0x1234), None, "still unknown");
        // The next collection that sees it asks again; an enumeration that does not list it ignores it.
        a.learn_with(&[0x1234], |a| {
            a.refresh_from(Some(Ok(inventory_ignoring(&[]))))
        });
        assert_eq!(a.is_hardware(0x1234), Some(false));
    }

    #[test]
    fn a_device_change_that_could_not_be_taken_is_taken_with_a_later_collection() {
        let mut a = Adapters::default();
        a.stale = !a.refresh_from(None);
        assert!(a.stale, "no enumeration during the settle time");
        // A collection without any unknown LUID still asks, since the change is not taken yet.
        a.learn_with(&[], |a| a.refresh_from(Some(Ok(inventory_ignoring(&[7])))));
        assert_eq!((a.stale, a.is_hardware(7)), (false, Some(false)));
    }

    /// Item 261: adapters loaded during a settle time of the D3DKMT calls (no enumeration made), or by an
    /// enumeration that failed, are taken by the first collection after it, unknown LUIDs or not; until then
    /// an unknown LUID is not ignored.
    #[test]
    fn adapters_loaded_during_a_settle_time_are_taken_after_it() {
        let failed = Some(Err(perfy_win::Error::Timeout { api: "test" }));
        let mut seen = Vec::new();
        for taken in [None, failed] {
            let mut a = Adapters::load_from(taken);
            let during = (a.stale, a.is_hardware(7));
            a.learn_with(&[], |a| a.refresh_from(Some(Ok(inventory_ignoring(&[7])))));
            seen.push((during, (a.stale, a.is_hardware(7))));
        }
        assert_eq!(seen, [((true, None), (false, Some(false))); 2]);
    }

    #[test]
    fn an_enumeration_that_fails_keeps_the_adapters_known_so_far() {
        let mut a = Adapters::default();
        a.refresh_from(Some(Ok(inventory_ignoring(&[7]))));
        let taken = a.refresh_from(Some(Err(perfy_win::Error::Timeout { api: "test" })));
        assert!(!taken, "nothing taken");
        assert_eq!(a.is_hardware(7), Some(false));
    }

    /// An enumeration that failed teaches nothing either (BC-784: a failed observation is not a lasting answer):
    /// the unknown LUID is not put on the ignore list for good, and a device change stays to be taken.
    #[test]
    fn an_unknown_luid_is_not_ignored_after_an_enumeration_that_failed() {
        let mut a = Adapters {
            since_inventory: REINVENTORY_TICKS,
            stale: true,
            ..Adapters::default()
        };
        a.learn_with(&[0x1234], |a| {
            a.refresh_from(Some(Err(perfy_win::Error::Timeout { api: "test" })))
        });
        assert_eq!((a.is_hardware(0x1234), a.stale), (None, true));
    }

    /// NPU-EXCLUDE: the adapters taken from an inventory with a compute-only adapter (an NPU) and no GPU of that
    /// LUID: the NPU's `Compute` engine at 80 % adds nothing to the process, whose compute use is the dGPU's 10 %,
    /// and the NPU's LUID is known, so it is not reported as unknown (no re-enumeration).
    #[test]
    fn a_compute_only_adapter_adds_nothing_to_a_process() {
        const NPU: u32 = 0xA001;
        let inv = gpu::Inventory {
            gpus: Vec::new(),
            compute: vec![(
                perfy_model::identity::EntityKey::gpu(r"PCI\VEN_8086&DEV_643E\0").unwrap(),
                u64::from(NPU),
            )],
            ignored_luids: vec![u64::from(VIRTUAL)],
        };
        let mut adapters = Adapters::default();
        adapters.adopt(&inv);
        adapters.hardware = vec![u64::from(DGPU)];
        let items = [
            item(9, NPU, 0, "Compute 0", 80.0),
            item(9, DGPU, 4, "Compute 0", 10.0),
        ];
        let (m, unknown, _) = aggregate(&samples(&items), &adapters);
        assert_eq!(m.get(&9), Some(&use_(0.0, 0.10, 0.0)));
        assert!(unknown.is_empty(), "{unknown:?}");
    }

    #[test]
    fn invalid_items_give_none_and_values_are_clamped() {
        let mut first = item(5, DGPU, 0, "3D", 12.0);
        first.status = INVALID;
        let items = [
            first,
            item(6, DGPU, 0, "3D", 101.5),
            item(6, DGPU, 4, "Compute 0", f64::NAN),
            item(6, DGPU, 9, "Video Codec 0", -3.0),
        ];
        let (m, _, _) = aggregate(&samples(&items), &Fixed);
        assert_eq!(m.get(&5), Some(&None), "instances without a valid value");
        assert_eq!(m.get(&6), Some(&use_(1.0, 0.0, 0.0)));
    }

    #[test]
    fn malformed_and_overlong_names_are_skipped_and_counted() {
        let mut long = item(9, DGPU, 0, "3D", 50.0);
        long.instance.push_str(&"x".repeat(MAX_ENGINE_NAME_BYTES));
        let items = [
            pdh::Sample {
                instance: "pid_x_luid_0x0_0x1_phys_0_eng_0_engtype_3D".to_owned(),
                value: 50.0,
                status: VALID,
            },
            pdh::Sample {
                instance: "pid_99999999999_luid_0x00000000_0x0000D1A2_phys_0_eng_0_engtype_3D"
                    .to_owned(),
                value: 50.0,
                status: VALID,
            },
            long,
            item(1, DGPU, 0, "3D", 50.0),
        ];
        let (m, _, skipped) = aggregate(&samples(&items), &Fixed);
        assert_eq!(m.len(), 1);
        assert_eq!(skipped.names, 3);
    }

    #[test]
    fn pids_beyond_the_cap_are_counted_not_kept() {
        let items: Vec<pdh::Sample> = (0..MAX_PROCESSES as u32 + 3)
            .map(|pid| item(pid, DGPU, 0, "3D", 1.0))
            .collect();
        let (m, _, skipped) = aggregate(&samples(&items), &Fixed);
        assert_eq!(m.len(), MAX_PROCESSES);
        assert_eq!(skipped.processes, 3);
    }

    #[test]
    fn a_pid_without_instances_used_no_gpu() {
        let (m, _, _) = aggregate(&samples(&[item(100, DGPU, 0, "3D", 40.0)]), &Fixed);
        assert_eq!(of_pid(Some(&m), 100), use_(0.40, 0.0, 0.0));
        assert_eq!(of_pid(Some(&m), 200), use_(0.0, 0.0, 0.0));
        assert_eq!(of_pid(Some(&m), u64::MAX), use_(0.0, 0.0, 0.0));
        assert_eq!(of_pid(None, 100), None, "no collection, no value");
    }

    /// Pieces the name campaign splices in: grammar tokens, hex and decimal edge values, separators.
    const PIECES: [&str; 16] = [
        "pid_",
        "_luid_",
        "0x",
        "_phys_",
        "_eng_",
        "_engtype_",
        "FFFFFFFF",
        "100000000",
        "4294967296",
        "18446744073709551616",
        "-1",
        "_",
        "3D",
        "Video Codec",
        "\u{FFFD}",
        "",
    ];

    /// A valid instance name (sometimes of an adapter the filter does not know), then zero to four mutations:
    /// a character replaced, removed or doubled, a piece inserted, or a cut.
    fn engine_name(g: &mut perfy_testkit::Rng) -> String {
        let luid = [DGPU, DGPU, DGPU, IGPU, VIRTUAL, 0x1234][g.below(6) as usize];
        let engtype = [
            "3D",
            "High Priority 3D",
            "Compute 0",
            "Video Decode 1",
            "Copy",
            "Security",
        ][g.below(6) as usize];
        let mut name: Vec<char> = format!(
            "pid_{}_luid_0x{:08X}_0x{luid:08X}_phys_{}_eng_{}_engtype_{engtype}",
            g.below(70_000),
            u32::from(g.chance(0.1)),
            u32::from(g.chance(0.1)),
            g.below(40)
        )
        .chars()
        .collect();
        for _ in 0..g.below(5) {
            let at = g.below(name.len() as u64 + 1) as usize;
            match g.below(5) {
                0 if at < name.len() => {
                    name[at] = char::from(b"0_x9AFz -"[g.below(9) as usize]);
                }
                1 if at < name.len() => {
                    name.remove(at);
                }
                2 if at < name.len() => {
                    let c = name[at];
                    name.insert(at, c);
                }
                3 => {
                    let piece = PIECES[g.below(PIECES.len() as u64) as usize];
                    for (k, c) in piece.chars().enumerate() {
                        name.insert(at + k, c);
                    }
                }
                _ => name.truncate(at),
            }
        }
        name.into_iter().collect()
    }

    /// Runs the name campaign; returns the names kept and skipped. A panic or a value outside 0-1 fails the
    /// case with its replay seed.
    fn name_campaign(label: &str, cases: u64) -> (u64, u64) {
        let (mut kept, mut skipped) = (0u64, 0u64);
        check(label, cases, |g, _| {
            let items = [pdh::Sample {
                instance: engine_name(g),
                value: g.unit_f64() * 210.0 - 10.0,
                status: VALID,
            }];
            let (m, _, s) = std::panic::catch_unwind(|| aggregate(&samples(&items), &Fixed))
                .map_err(|_| format!("panicked on {:?}", items[0].instance))?;
            skipped += s.names;
            kept += u64::from(!m.is_empty());
            match m
                .values()
                .flatten()
                .find(|u| !(0.0..=1.0).contains(&u.busiest()))
            {
                Some(u) => Err(format!("out of range: {u:?}")),
                None => Ok(()),
            }
        });
        (kept, skipped)
    }

    /// SG4-F14: mutated engine instance names never panic and never give a value outside 0-1; the guard keeps
    /// the campaign from holding vacuously (names are kept and names are skipped).
    #[test]
    fn arbitrary_instance_names_never_panic() {
        let (kept, skipped) = name_campaign("process_gpu_names", 100_000);
        // BC-3412: one replayed case keeps or skips one name.
        if perfy_testkit::prop::whole_campaigns() {
            assert!(kept > 10_000, "{kept} kept");
            assert!(skipped > 10_000, "{skipped} skipped");
        }
    }

    #[test]
    fn slow_arbitrary_instance_names_never_panic_in_a_million_cases() {
        let (kept, skipped) = name_campaign("process_gpu_names_slow", 1_000_000);
        if perfy_testkit::prop::whole_campaigns() {
            assert!(kept > 100_000 && skipped > 100_000, "{kept} {skipped}");
        }
    }

    #[test]
    fn os_two_collections_give_values_for_live_pids() {
        // The GPU Engine counters open on any Windows 11 PC, with or without a GPU (R477-F12).
        let mut g = ProcessGpu::new().expect("the GPU Engine counters open");
        assert_eq!(g.sample(), None, "the first collection is a baseline");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let Some(m) = g.sample() else {
            panic!("the second collection gives values");
        };
        for u in m.values().flatten() {
            assert!((0.0..=1.0).contains(&u.util_3d));
        }
        assert_eq!(g.skipped(), Skipped::default());
        g.reset();
        assert_eq!(g.sample(), None, "after resume, a baseline again");
    }
}
