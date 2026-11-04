//! NPU-EXCLUDE and ADAPTER-DOCTOR: the placement of D3DKMT adapters ([`place`]) on fixture adapter lists, and the
//! rows `doctor` lists ([`adapter_rows`], [`engine_names`]). Only this desktop's values are recorded on real hardware
//! (sensors.md section 5.1); the other device ids, type flags and PCI base classes are illustrative until a tester's
//! capture (ADAPTER-DOCTOR), so each NPU fixture is placed with RenderSupported set and clear.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::check;

/// One fixture adapter: LUID, type flags, PCI vendor and device (an instance id `PCI\VEN_v&DEV_d\<luid>`), PCI base
/// class.
fn adapter(luid: u64, flags: u32, ven_dev: (u16, u16), base: Option<u8>) -> AdapterFacts {
    AdapterFacts {
        luid,
        flags: Some(flags),
        instance: Some(format!(
            r"PCI\VEN_{:04X}&DEV_{:04X}&SUBSYS_00000000&REV_00\4&1&0&{luid:04X}",
            ven_dev.0, ven_dev.1
        )),
        pci_base_class: base,
    }
}

fn gpu_of(a: &AdapterFacts) -> Placement {
    Placement::Gpu(EntityKey::gpu(a.instance.as_deref().unwrap()).unwrap())
}

fn compute_of(a: &AdapterFacts) -> Placement {
    Placement::Compute(EntityKey::gpu(a.instance.as_deref().unwrap()).unwrap())
}

/// The RX 9070 (0x230B) and the integrated GPU (0x2303) of this desktop (sensors.md section 5.1).
fn this_desktop() -> Vec<AdapterFacts> {
    let dgpu = adapter(0x10, 0x230B, (0x1002, 0x7550), None);
    let igpu = adapter(0x11, 0x2303, (0x1002, 0x13C0), None);
    // The Meta virtual monitor aliases the RX 9070's PnP key; the Basic Render Driver is a software device.
    let alias = AdapterFacts {
        luid: 0x12,
        flags: Some(0x342),
        ..dgpu.clone()
    };
    let software = adapter(0x13, 0x105, (0x1414, 0x008C), None);
    vec![dgpu, igpu, alias, software]
}

#[test]
fn this_desktop_keeps_its_two_gpus_and_drops_the_alias_and_the_software_renderer() {
    let adapters = this_desktop();
    let placed = place(&adapters);
    assert_eq!(
        placed,
        [
            gpu_of(&adapters[0]),
            gpu_of(&adapters[1]),
            Placement::Ignored,
            Placement::Ignored
        ]
    );
}

#[test]
fn an_intel_npu_is_compute_with_or_without_the_render_bit() {
    for npu_flags in [0x2901, 0x2900] {
        let igpu = adapter(0x20, 0x2303, (0x8086, 0x64A0), None);
        let npu = adapter(0x21, npu_flags, (0x8086, 0x643E), Some(0x12));
        let placed = place(&[npu.clone(), igpu.clone()]);
        assert_eq!(placed, [compute_of(&npu), gpu_of(&igpu)], "{npu_flags:#x}");
    }
}

/// A switchable laptop: the integrated GPU sets HybridIntegrated, the discrete one HybridDiscrete with
/// DisplaySupported clear (mux-less); both stay GPUs and get their kinds from the hybrid bits, the NPU is compute.
#[test]
fn a_hybrid_laptop_keeps_both_gpus_and_its_npu_is_compute() {
    for npu_flags in [0x2901, 0x2900] {
        let igpu = adapter(0x30, 0x2323, (0x8086, 0x7D55), None);
        let dgpu = adapter(0x31, 0x2311, (0x10DE, 0x28E0), None);
        let npu = adapter(0x32, npu_flags, (0x8086, 0x7D1D), Some(0x12));
        let placed = place(&[igpu.clone(), dgpu.clone(), npu.clone()]);
        assert_eq!(
            placed,
            [gpu_of(&igpu), gpu_of(&dgpu), compute_of(&npu)],
            "{npu_flags:#x}"
        );
        assert_eq!(
            crate::inventory::platform::gpu_kind(Some(0x2323), Some(0)),
            "integrated"
        );
        assert_eq!(
            crate::inventory::platform::gpu_kind(Some(0x2311), Some(1 << 30)),
            "discrete"
        );
    }
}

#[test]
fn an_amd_xdna_npu_is_compute() {
    for npu_flags in [0x0801, 0x0800] {
        let igpu = adapter(0x40, 0x2303, (0x1002, 0x150E), None);
        let npu = adapter(0x41, npu_flags, (0x1022, 0x17F0), Some(0x11));
        assert_eq!(
            place(&[igpu.clone(), npu.clone()]),
            [gpu_of(&igpu), compute_of(&npu)],
            "{npu_flags:#x}"
        );
    }
}

/// The MCDM exception: a compute-only adapter that is a PCI display controller and sets RenderSupported is a GPU
/// in MCDM mode (a datacenter card), and stays a GPU; without its base class, or without RenderSupported, it is
/// compute.
#[test]
fn an_mcdm_display_class_gpu_stays_a_gpu() {
    let mcdm = adapter(0x50, 0x0901, (0x10DE, 0x1EB8), Some(PCI_DISPLAY_CONTROLLER));
    assert_eq!(place(std::slice::from_ref(&mcdm)), [gpu_of(&mcdm)]);
    let unknown_class = AdapterFacts {
        pci_base_class: None,
        ..mcdm.clone()
    };
    assert_eq!(
        place(std::slice::from_ref(&unknown_class)),
        [compute_of(&unknown_class)]
    );
    let no_render = AdapterFacts {
        flags: Some(0x0900),
        ..mcdm.clone()
    };
    assert_eq!(
        place(std::slice::from_ref(&no_render)),
        [compute_of(&no_render)]
    );
}

/// AGENTS.md section 15: an adapter whose type, PnP key or entity cannot be read is ignored, and the GPUs next to it
/// are placed as without it.
#[test]
fn adapters_that_cannot_be_read_are_ignored() {
    let dgpu = adapter(0x60, 0x230B, (0x1002, 0x7550), None);
    let no_flags = AdapterFacts {
        flags: None,
        ..adapter(0x61, 0x2303, (0x1002, 0x13C0), None)
    };
    let no_key = AdapterFacts {
        instance: None,
        ..adapter(0x62, 0x2303, (0x1002, 0x13C1), None)
    };
    let empty_key = AdapterFacts {
        instance: Some(String::new()),
        ..adapter(0x63, 0x2303, (0x1002, 0x13C2), None)
    };
    let bad_entity = AdapterFacts {
        instance: Some("PCI\\VEN_1002\u{7}".to_owned()),
        ..adapter(0x64, 0x0801, (0x1022, 0x17F0), Some(0x11))
    };
    let duplicate = AdapterFacts {
        luid: 0x65,
        ..dgpu.clone()
    };
    let placed = place(&[
        no_flags,
        dgpu.clone(),
        no_key,
        empty_key,
        bad_entity,
        duplicate,
    ]);
    assert_eq!(
        placed,
        [
            Placement::Ignored,
            gpu_of(&dgpu),
            Placement::Ignored,
            Placement::Ignored,
            Placement::Ignored,
            Placement::Ignored
        ]
    );
}

/// A compute-only adapter whose base class could not be read (`None`) is not a GPU, even with RenderSupported; the
/// GPUs of the list are unaffected.
#[test]
fn a_base_class_read_error_leaves_a_compute_adapter_out_of_the_gpus() {
    let igpu = adapter(0x70, 0x2303, (0x8086, 0x64A0), None);
    let npu = adapter(0x71, 0x2901, (0x8086, 0x643E), None);
    assert_eq!(
        place(&[igpu.clone(), npu.clone()]),
        [gpu_of(&igpu), compute_of(&npu)]
    );
}

/// The LUIDs that are not a GPU's: every compute-only and every ignored adapter, so a PDH item of one of them is
/// known and never asks for a re-enumeration (`GpuPdh::known`, `process_gpu::Adapters`).
#[test]
fn compute_luids_are_known_and_never_reach_a_gpu_slot() {
    let npu = EntityKey::gpu(r"PCI\VEN_8086&DEV_643E\0").unwrap();
    let inv = Inventory {
        gpus: Vec::new(),
        compute: vec![(npu, 0x21)],
        ignored_luids: vec![0x13, 0x12],
    };
    let mut luids = inv.non_gpu_luids();
    luids.sort_unstable();
    assert_eq!(luids, [0x12, 0x13, 0x21]);
}

/// A random adapter list: 0-64 adapters with random flags (often with the bits that decide), random or absent
/// instance ids (some shared, so duplicates occur) and base classes.
fn random_adapters(rng: &mut perfy_testkit::Rng) -> Vec<AdapterFacts> {
    let n = rng.below(65) as usize;
    (0..n)
        .map(|i| {
            let flags = match rng.below(4) {
                0 => None,
                1 => Some(rng.next_u64() as u32),
                _ => Some(
                    [
                        0x230B, 0x2303, 0x342, 0x105, 0x2901, 0x0801, 0x0901, 0x0900, 0x2,
                    ][rng.below(9) as usize],
                ),
            };
            let instance = match rng.below(5) {
                0 => None,
                1 => Some(String::new()),
                2 => Some(format!("PCI\\VEN_{:04X}\u{1}", rng.below(4))),
                _ => Some(format!(
                    r"PCI\VEN_1002&DEV_{:04X}\{}",
                    rng.below(8),
                    rng.below(4)
                )),
            };
            let pci_base_class = match rng.below(3) {
                0 => None,
                1 => Some(PCI_DISPLAY_CONTROLLER),
                _ => Some(rng.below(256) as u8),
            };
            AdapterFacts {
                luid: i as u64,
                flags,
                instance,
                pci_base_class,
            }
        })
        .collect()
}

/// The placement's invariants on one list: one placement per adapter; GPU and compute entities unique over both
/// lists; a GPU is a `Gpu`-class adapter, or a compute-only one with base class 0x03 and RenderSupported; a compute
/// placement is a compute-only adapter without that pair.
fn placement_holds(adapters: &[AdapterFacts]) -> Result<(), String> {
    let placed = place(adapters);
    if placed.len() != adapters.len() {
        return Err(format!(
            "{} placements for {} adapters",
            placed.len(),
            adapters.len()
        ));
    }
    let mut seen: Vec<&EntityKey> = Vec::new();
    for (a, p) in adapters.iter().zip(&placed) {
        let class = a.flags.map(d3dkmt::classify);
        let mcdm_gpu = a.pci_base_class == Some(PCI_DISPLAY_CONTROLLER)
            && a.flags
                .is_some_and(|f| f & d3dkmt::adapter_type::RENDER_SUPPORTED != 0);
        let entity = match p {
            Placement::Ignored => continue,
            Placement::Gpu(e) => {
                let ok = class == Some(d3dkmt::AdapterClass::Gpu)
                    || (class == Some(d3dkmt::AdapterClass::Compute) && mcdm_gpu);
                if !ok {
                    return Err(format!("{a:?} placed as a GPU"));
                }
                e
            }
            Placement::Compute(e) => {
                if class != Some(d3dkmt::AdapterClass::Compute) || mcdm_gpu {
                    return Err(format!("{a:?} placed as compute"));
                }
                e
            }
        };
        if seen.contains(&entity) {
            return Err(format!("{entity:?} placed twice"));
        }
        seen.push(entity);
    }
    Ok(())
}

/// AGENTS.md section 15, garbage: any adapter list is placed without a panic, each adapter once.
#[test]
fn placement_never_panics_and_places_each_adapter_once() {
    check("gpu-placement", 20_000, |rng, _| {
        placement_holds(&random_adapters(rng))
    });
}

#[test]
fn slow_placement_campaign_of_a_million_cases() {
    check("gpu-placement-slow", 1_000_000, |rng, _| {
        placement_holds(&random_adapters(rng))
    });
}

/// Valid on any Windows 11 PC: an adapter with ComputeOnly that is not a PCI display controller is no GPU entity of
/// the inventory, read independently of it from D3DKMT and the configuration manager; and each adapter is placed
/// once. Checks nothing more where no compute-only adapter exists (this machine).
#[test]
fn os_no_compute_only_adapter_is_a_gpu_entity() {
    let inv = inventory().unwrap();
    for a in d3dkmt::adapters().unwrap() {
        let Ok(flags) = a.adapter_type() else {
            continue;
        };
        if flags & d3dkmt::adapter_type::COMPUTE_ONLY == 0 {
            continue;
        }
        let Ok(key) = a.pnp_key(0) else {
            continue;
        };
        let id = d3dkmt::instance_id_from_key(&key);
        let display = pci::locate(id)
            .ok()
            .and_then(|node| pci::base_class(node).ok().flatten())
            == Some(PCI_DISPLAY_CONTROLLER);
        if let (Ok(entity), false) = (EntityKey::gpu(id), display) {
            assert!(inv.gpus.iter().all(|g| g.entity != entity), "{entity:?}");
        }
    }
    let luids: Vec<u64> = inv
        .gpus
        .iter()
        .map(|g| g.luid)
        .chain(inv.non_gpu_luids())
        .collect();
    let mut unique = luids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), luids.len(), "each adapter placed once");
}

// --- ADAPTER-DOCTOR: the adapter rows -----------------------------------------------------------------------

fn engine_item(pid: u32, luid_low: u32, phys: u32, engtype: &str) -> String {
    format!("pid_{pid}_luid_0x00000000_0x{luid_low:08X}_phys_{phys}_eng_0_engtype_{engtype}")
}

/// The engine type names of each LUID: deduplicated over processes, sorted, physical adapter 0 only; names outside
/// the grammar skipped.
#[test]
fn engine_names_are_deduplicated_and_sorted_per_adapter() {
    let names = [
        engine_item(4, 0x10, 0, "Video Codec 0"),
        engine_item(4, 0x10, 0, "3D"),
        engine_item(9, 0x10, 0, "3D"),
        engine_item(9, 0x10, 0, "Compute 0"),
        engine_item(9, 0x10, 1, "Other"),
        engine_item(4, 0x20, 0, "Compute"),
        "pid_x_luid_garbage".to_owned(),
    ];
    let by = engine_names(names.iter().map(String::as_str));
    assert_eq!(by[&0x10], ["3D", "Compute 0", "Video Codec 0"]);
    assert_eq!(by[&0x20], ["Compute"]);
    assert_eq!(by.len(), 2);
}

/// Hostile names: at most 16 per adapter, each escaped and cut to 32 bytes, from any number of instances.
#[test]
fn engine_names_are_escaped_and_bounded() {
    let long = "E".repeat(200);
    let mut names: Vec<String> = (0..1000)
        .map(|i| engine_item(i, 0x30, 0, &format!("Engine {i:04}")))
        .collect();
    names.push(engine_item(1, 0x31, 0, &long));
    names.push(engine_item(1, 0x31, 0, "Bad\u{202e}name\u{1b}"));
    let by = engine_names(names.iter().map(String::as_str));
    assert_eq!(by[&0x30].len(), MAX_ENGINE_NAMES);
    assert_eq!(by[&0x30][0], "Engine 0000", "the first in sorted order");
    assert!(by[&0x31].iter().all(|n| n.len() <= MAX_ENGINE_NAME_TEXT));
    assert!(
        by[&0x31]
            .iter()
            .all(|n| !n.contains('\u{202e}') && !n.contains('\u{1b}')),
        "{:?}",
        by[&0x31]
    );
}

/// Garbage: any instance text gives names within the bounds, never a panic.
#[test]
fn engine_names_never_panic_on_arbitrary_text() {
    check("gpu-engine-names", 5_000, |rng, _| {
        let alphabet = "pid_luxhysengtyp0123456789abcdefABCDEFX \u{202e}\u{1}é";
        let chars: Vec<char> = alphabet.chars().collect();
        let names: Vec<String> = (0..rng.below(20))
            .map(|_| {
                let len = rng.below(120) as usize;
                let tail: String = (0..len)
                    .map(|_| chars[rng.below(chars.len() as u64) as usize])
                    .collect();
                if rng.chance(0.5) {
                    engine_item(1, rng.below(3) as u32, 0, &tail)
                } else {
                    tail
                }
            })
            .collect();
        let by = engine_names(names.iter().map(String::as_str));
        if by.values().all(|v| {
            v.len() <= MAX_ENGINE_NAMES && v.iter().all(|n| n.len() <= MAX_ENGINE_NAME_TEXT)
        }) {
            Ok(())
        } else {
            Err(format!("{by:?}"))
        }
    });
}

/// Valid on any Windows 11 PC: every adapter is listed once, placed as the inventory places it, without anything
/// that identifies the device beyond its PCI ids.
#[test]
fn os_adapter_rows_list_every_adapter_as_the_inventory_places_it() {
    let rows = adapter_rows().unwrap();
    let inv = inventory().unwrap();
    assert_eq!(
        rows.len(),
        inv.gpus.len() + inv.compute.len() + inv.ignored_luids.len()
    );
    assert_eq!(
        rows.iter().filter(|r| r.placed == "gpu").count(),
        inv.gpus.len()
    );
    assert_eq!(
        rows.iter().filter(|r| r.placed == "compute").count(),
        inv.compute.len()
    );
    let text = format!("{rows:?}");
    assert!(!text.contains('\\') && !text.contains('&'), "{text}");
}

/// Valid on any Windows 11 PC: each GPU that is a PCI device answers its power-state query with a state or none,
/// never an error.
#[test]
fn os_every_gpu_reads_a_device_power_state() {
    for g in inventory().unwrap().gpus {
        let Ok(key) = g.adapter.pnp_key(0) else {
            continue;
        };
        let id = d3dkmt::instance_id_from_key(&key);
        if !id.starts_with(r"PCI\") {
            continue;
        }
        let node = pci::locate(id).unwrap();
        assert!(
            pci::power_state(node).is_ok(),
            "{:?}",
            pci::power_state(node)
        );
    }
}
