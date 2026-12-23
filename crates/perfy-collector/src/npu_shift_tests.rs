//! NPU-EXCLUDE shifts the inventory's `gpu.N` indices once on a PC whose NPU passed the old GPU filter: the first
//! snapshot after the upgrade drops the NPU, and the GPUs that sorted after it move down one index (npu.md section
//! 5.1, risks; the #85 class). These tests store that history through the store's own change events, from facts
//! built by the collector's GPU placement (`perfy_collect::providers::gpu::place`) and inventory builder
//! (`perfy_collect::inventory::gpu_facts`), and run Advice's post-BIOS checks (D1) and stability watch (D2) of
//! `perfy-analyze` over it: they pair devices by identity (#85a), so the shift raises no alert.

use perfy_analyze::advice::inputs::SystemLog;
use perfy_analyze::advice::watch::{post_bios, stability_watch};
use perfy_analyze::advice::{ChangeEvent, State};
use perfy_collect::inventory::{Facts, GpuRead, gpu_facts};
use perfy_collect::providers::gpu::{AdapterFacts, Placement, place};
use perfy_model::identity::EntityKey;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use perfy_store::db::{Access, open};
use perfy_store::event::Event;
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// A hybrid laptop with an NPU (illustrative ids, npu.md section 3): the NVIDIA dGPU (HybridDiscrete), the Intel
/// NPU (compute-only with RenderSupported, case 1) and the Intel iGPU (HybridIntegrated). In entity order the dGPU
/// is first and the NPU sorts before the iGPU, so dropping the NPU moves the iGPU from `gpu.2` to `gpu.1`.
const DGPU: &str = r"PCI\VEN_10DE&DEV_28E0&SUBSYS_00000000&REV_A1\4&1&0&0008";
const NPU: &str = r"PCI\VEN_8086&DEV_643E&SUBSYS_00000000&REV_04\3&11583659&0&58";
const IGPU: &str = r"PCI\VEN_8086&DEV_64A0&SUBSYS_00000000&REV_04\3&11583659&0&10";

fn adapters() -> Vec<AdapterFacts> {
    let facts = |luid, flags, instance: &str, base| AdapterFacts {
        luid,
        flags: Some(flags),
        instance: Some(instance.to_owned()),
        pci_base_class: base,
    };
    vec![
        facts(1, 0x2311, DGPU, None),
        facts(2, 0x2901, NPU, Some(0x12)),
        facts(3, 0x2323, IGPU, None),
    ]
}

/// What the inventory reads of each adapter of the fixture (`gpu.N.vram`, BAR, kind, name). The NPU's Resizable
/// BAR state is `on` and the iGPU's `off` (N4-W2C-09): paired by index, `gpu.1` would read "on before, off now",
/// the regression the post-BIOS checks alert on, so the tests below fail unless devices are paired by identity.
fn read_of(entity: &EntityKey) -> GpuRead {
    let is = |id: &str| EntityKey::gpu(id).ok().as_ref() == Some(entity);
    let (ven_dev, vram, bar, kind, name) = if is(DGPU) {
        (
            (0x10DE, 0x28E0),
            8 * GIB,
            8 * GIB,
            "discrete",
            "NVIDIA GeForce RTX 4060 Laptop GPU",
        )
    } else if is(NPU) {
        // With no hybrid bit and a non-local budget its kind was `discrete`. Illustrative: a 16 MiB segment that its
        // BAR maps whole (Resizable BAR `on`); a real NPU may have no dedicated segment (`unknown`).
        (
            (0x8086, 0x643E),
            16 * MIB,
            16 * MIB,
            "discrete",
            "Intel(R) AI Boost",
        )
    } else {
        // A BAR smaller than the segment: Resizable BAR `off`, before and after the shift.
        (
            (0x8086, 0x64A0),
            128 * MIB,
            64 * MIB,
            "integrated",
            "Intel(R) Arc(TM) Graphics",
        )
    };
    GpuRead {
        entity: entity.clone(),
        ven_dev: Some(ven_dev),
        vram: Some(vram),
        largest_bar: Some(bar),
        kind: Some(kind),
        hags: Some(true),
        name: Some(name.to_owned()),
    }
}

/// The GPUs of the inventory before NPU-EXCLUDE (the old filter let the NPU through: every adapter with
/// RenderSupported) and after it (the placement's GPUs).
fn gpus(npu_excluded: bool) -> Vec<GpuRead> {
    if npu_excluded {
        place(&adapters())
            .into_iter()
            .filter_map(|p| match p {
                Placement::Gpu(e) => Some(read_of(&e)),
                Placement::Compute(_) | Placement::Ignored => None,
            })
            .collect()
    } else {
        [DGPU, NPU, IGPU]
            .iter()
            .map(|id| read_of(&EntityKey::gpu(id).unwrap()))
            .collect()
    }
}

/// One inventory snapshot `days_ago`: the BIOS version, the memory speed and the GPUs.
fn snapshot(days_ago: i64, bios: &str, speed: &str, npu_excluded: bool) -> Snapshot {
    let mut f = Facts::default();
    f.put("bios.version", bios);
    f.put("memory.count", "1");
    f.put("memory.0.configured_speed", speed);
    gpu_facts(&mut f, &gpus(npu_excluded));
    f.into_snapshot(Timestamp::from_secs(NOW - days_ago * DAY))
}

/// Stores the snapshots in order through the store's writer and returns the latest one and the change events the
/// store wrote, as Advice reads them (`advice_cmd::evaluate`).
fn stored(dir: &TestDir, snapshots: &[Snapshot]) -> (Snapshot, Vec<ChangeEvent>) {
    let db = dir.join("perfy.db");
    {
        let conn = open(&db, Access::ReadWrite).unwrap();
        let mut w = Writer::resume(conn, StagePolicy::default()).unwrap();
        crate::analytics::tests::no_flush(&w);
        for s in snapshots {
            w.record_inventory(s).unwrap();
        }
    }
    let view = StoreView::open(&db).unwrap();
    let changes = view
        .events(
            Timestamp::from_secs(NOW - 30 * DAY),
            Timestamp::from_secs(NOW),
        )
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Event::InventoryChange { ts, key, old, new } => Some(ChangeEvent {
                at: ts,
                key,
                old,
                new,
            }),
            _ => None,
        })
        .collect();
    (view.latest_inventory().unwrap().unwrap(), changes)
}

#[test]
fn the_placement_drops_the_npu_and_shifts_the_igpu_down_one_index() {
    let before = snapshot(6, "1.10", "4800 MT/s", false);
    let after = snapshot(2, "1.10", "4800 MT/s", true);
    assert_eq!(
        (
            before.get("gpu.count"),
            before.get("gpu.1.device"),
            before.get("gpu.2.device")
        ),
        (Some("3"), Some("8086:643E"), Some("8086:64A0"))
    );
    assert_eq!(
        (
            after.get("gpu.count"),
            after.get("gpu.1.device"),
            after.get("gpu.2.device")
        ),
        (Some("2"), Some("8086:64A0"), None)
    );
    assert_eq!(after.get("gpu.0.device"), Some("10DE:28E0"));
}

/// The BIOS changed while the NPU was listed, then the upgrade dropped it: D1 compares each GPU with itself across
/// the shift, finds no regression (the dGPU keeps Resizable BAR on, the iGPU its state), and names the NPU as no
/// longer listed; it raises no alert and advises nothing.
#[test]
fn post_bios_raises_no_alert_across_the_npu_shift() {
    let dir = TestDir::new("npu-shift-bios");
    let (now, changes) = stored(
        &dir,
        &[
            snapshot(6, "1.10", "4800 MT/s", false),
            snapshot(5, "1.20", "4800 MT/s", false),
            snapshot(2, "1.20", "4800 MT/s", true),
        ],
    );
    assert!(
        changes.iter().any(|c| c.key == "gpu.1.device"),
        "the shift is stored as change events: {changes:?}"
    );
    let before = snapshot(6, "1.10", "4800 MT/s", false);
    assert_eq!(
        (
            before.get("gpu.1.resizable_bar"),
            now.get("gpu.1.resizable_bar")
        ),
        (Some("on"), Some("off")),
        "paired by index, gpu.1 would be a Resizable BAR regression"
    );
    let item = post_bios(Some(&now), &changes, Timestamp::from_secs(NOW)).expect("a BIOS change");
    assert_eq!(item.state, State::Ok, "{item:?}");
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        // LV-08: named by its name in the earlier snapshot, as the window names it.
        item.notes.iter().any(|n| n
            == "The graphics adapter Intel(R) AI Boost was listed before the BIOS change and is not listed now; it \
                was not compared."),
        "{:?}",
        item.notes
    );
}

/// The upgrade dropped the NPU before the BIOS change: nothing about it is compared or named.
#[test]
fn post_bios_after_the_upgrade_does_not_see_the_npu() {
    let dir = TestDir::new("npu-shift-bios-later");
    let (now, changes) = stored(
        &dir,
        &[
            snapshot(6, "1.10", "4800 MT/s", false),
            snapshot(5, "1.10", "4800 MT/s", true),
            snapshot(2, "1.20", "4800 MT/s", true),
        ],
    );
    let item = post_bios(Some(&now), &changes, Timestamp::from_secs(NOW)).expect("a BIOS change");
    assert_eq!(item.state, State::Ok, "{item:?}");
    assert!(item.actions.is_empty());
    assert!(
        !item.notes.iter().any(|n| n.contains("643E")),
        "{:?}",
        item.notes
    );
}

/// A memory change starts the stability watch; the shift of the GPU indices in the same days is no configuration
/// change of the watch: with an empty System log it keeps watching, with no alert.
#[test]
fn the_stability_watch_raises_no_alert_across_the_npu_shift() {
    let dir = TestDir::new("npu-shift-watch");
    let (now, changes) = stored(
        &dir,
        &[
            snapshot(6, "1.20", "4800 MT/s", false),
            snapshot(3, "1.20", "6000 MT/s", false),
            snapshot(2, "1.20", "6000 MT/s", true),
        ],
    );
    let log = SystemLog::of_events(
        Timestamp::from_secs(NOW - 30 * 86_400),
        Timestamp::from_secs(NOW),
        &[],
    );
    let item = stability_watch(Some(&now), &changes, Some(&log), Timestamp::from_secs(NOW))
        .expect("a memory change");
    assert!(matches!(item.state, State::Watching { .. }), "{item:?}");
    assert!(item.actions.is_empty());
}
