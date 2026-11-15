//! 249 ADVICE-CONFIG (AR-06 to AR-09): the day-0 rules read the configuration before advising. Each test gives the
//! false-positive case that motivated a change and its positive case.

// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::boards::Vendor as BoardVendor;
use crate::advice::cpu_rules::{d12, d14};
use crate::advice::facts::{BiosRelease, CURRENT_DAYS, Fact, PlatformFacts};
use crate::advice::inputs::{IgpuUse, PowerLimitSummary};
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn today() -> Date {
    Date::of(Timestamp::from_secs(NOW))
}

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

fn with(base: &[(&'static str, &'static str)], extra: &[(&'static str, &'static str)]) -> Snapshot {
    let mut pairs: Vec<(&str, &str)> = base
        .iter()
        .filter(|(k, _)| !extra.iter().any(|(e, _)| e == k))
        .copied()
        .collect();
    pairs.extend(extra.iter().filter(|(_, v)| !v.is_empty()).copied());
    snap(&pairs)
}

fn no_problems(item: &Item) {
    for t in item.user_texts() {
        assert_eq!(
            super::super::words::problems(t),
            Vec::<String>::new(),
            "{t}"
        );
    }
}

/// The lid and battery facts of a laptop (LAP-05).
const LAPTOP: [(&str, &str); 3] = [
    ("system.lid", "yes"),
    ("system.chassis", "notebook"),
    ("battery.count", "1"),
];

// --- AR-07: laptops -----------------------------------------------------------------------------------------

/// An AMD board one BIOS behind its fact, with a Ryzen processor that the CPU table does not list as a laptop part.
const AMD_BOARD: &[(&str, &str)] = &[
    ("bios.version", "1.A50"),
    ("bios.date", "2025-02-14"),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ("cpu.name", "AMD Ryzen 7 8845HS w/ Radeon 780M Graphics"),
    ("cpu.vendor", "AuthenticAMD"),
];

fn amd_bios_fact() -> PlatformFacts {
    let mut f = PlatformFacts::none();
    f.bios = vec![
        Fact::new(
            BiosRelease {
                vendor: BoardVendor::Msi,
                board: "MPG X870E CARBON WIFI (MS-7E49)".to_owned(),
                version: "1.A93".to_owned(),
                date: Date::new(2026, 9, 3).expect("valid"),
            },
            Date::new(2026, 10, 3).expect("valid"),
            "test source",
            None,
        )
        .valid_for(CURRENT_DAYS),
    ];
    f
}

/// AR-07: an AMD laptop got the desktop flash steps (EXPO, Re-Size BAR, fan curves). Now it gets the power-adapter
/// step and SVM Mode only; the same board as a desktop keeps the desktop steps and no power-adapter step.
#[test]
fn d1_on_an_amd_laptop_gives_laptop_flash_steps() {
    let laptop = with(AMD_BOARD, &LAPTOP);
    let item = d1(Inv(Some(&laptop)), &amd_bios_fact(), today());
    assert_eq!(item.state, State::Advised);
    let steps = item.actions.join(" ");
    assert!(steps.contains("keep the laptop on AC power"), "{steps}");
    assert!(steps.contains("SVM Mode"), "{steps}");
    for desktop in ["EXPO", "Re-Size BAR", "fan curves", "memory profile"] {
        assert!(!steps.contains(desktop), "{desktop} in {steps}");
    }
    assert!(keys(&item).contains(&"system.lid"));
    no_problems(&item);

    let desktop = snap(AMD_BOARD);
    let item = d1(Inv(Some(&desktop)), &amd_bios_fact(), today());
    let steps = item.actions.join(" ");
    assert!(steps.contains("fan curves"), "{steps}");
    assert!(!steps.contains("AC power"), "{steps}");
}

fn keys(item: &Item) -> Vec<&str> {
    item.inventory_keys().collect()
}

/// Two EXPO modules at JEDEC speed on an AMD system.
const EXPO_AT_JEDEC: &[(&str, &str)] = &[
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("memory.0.part_number", "F5-6000J3040G32GX2-FX5"),
    ("memory.0.size", "32 GiB"),
    ("memory.0.configured_speed", "4800 MT/s"),
    ("memory.1.part_number", "F5-6000J3040G32GX2-FX5"),
    ("memory.1.size", "32 GiB"),
    ("memory.1.configured_speed", "4800 MT/s"),
];

/// AR-07: on a laptop D2 says first that the firmware may not have the setting, at medium confidence; a desktop starts
/// with the profile itself.
#[test]
fn d2_on_a_laptop_says_the_firmware_may_not_offer_the_setting() {
    let telemetry = Telemetry::default();
    let laptop = with(EXPO_AT_JEDEC, &LAPTOP);
    let item = d2(
        Inv(Some(&laptop)),
        &PlatformFacts::builtin(),
        today(),
        &telemetry,
    );
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions[0].contains("laptop maker's manual"),
        "{:?}",
        item.actions
    );
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    no_problems(&item);
    let desktop = snap(EXPO_AT_JEDEC);
    let item = d2(
        Inv(Some(&desktop)),
        &PlatformFacts::builtin(),
        today(),
        &telemetry,
    );
    assert!(item.actions[0].contains("EXPO"), "{:?}", item.actions);
    assert!(!item.actions.join(" ").contains("laptop"));
}

/// A discrete card whose BAR does not map its VRAM.
const BAR_OFF: &[(&str, &str)] = &[
    ("gpu.0.device", "10DE:2684"),
    ("gpu.0.kind", "discrete"),
    ("gpu.0.vram", "16 GiB"),
    ("gpu.0.bar_max", "256 MiB"),
    ("gpu.0.resizable_bar", "off"),
];

/// AR-07: on a laptop D3 says first that the firmware may not have the setting.
#[test]
fn d3_on_a_laptop_says_the_firmware_may_not_offer_the_setting() {
    let laptop = with(BAR_OFF, &LAPTOP);
    let item = d3(Inv(Some(&laptop)), &[]);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions[0].contains("a Re-Size BAR setting"),
        "{:?}",
        item.actions
    );
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    no_problems(&item);
    let desktop = snap(BAR_OFF);
    let item = d3(Inv(Some(&desktop)), &[]);
    assert!(!item.actions.join(" ").contains("laptop"));
}

/// An AMD laptop processor with 2 GiB reserved by its graphics and a discrete card.
const AMD_APU_AND_CARD: &[(&str, &str)] = &[
    ("cpu.name", "AMD Ryzen 7 8845HS w/ Radeon 780M Graphics"),
    ("gpu.0.kind", "integrated"),
    ("gpu.0.vram", "2 GiB"),
    ("gpu.1.kind", "discrete"),
    ("gpu.1.vram", "8 GiB"),
    ("memory.0.size", "16 GiB"),
    ("memory.1.size", "16 GiB"),
];

fn idle_igpu() -> IgpuUse {
    IgpuUse {
        gpu: "0".to_owned(),
        from: Timestamp::from_secs(NOW - 7 * DAY),
        to: Timestamp::from_secs(NOW),
        active_seconds: 6 * 3600,
        mean_3d: 0.002,
        mean_video: Some(0.0),
        mean_compute: Some(0.0),
        busy_days: 0,
    }
}

/// AR-07: the CPU table lists Intel laptop parts only, so an AMD laptop was advised to turn its integrated graphics
/// off, which can leave the built-in screen black. The shared laptop test keeps them on; the same parts in a desktop
/// keep the option.
#[test]
fn d12_on_an_amd_laptop_never_advises_turning_the_integrated_graphics_off() {
    let laptop = with(AMD_APU_AND_CARD, &LAPTOP);
    let item = d12(Inv(Some(&laptop)), &Telemetry::default(), &[idle_igpu()]);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions[0].contains("Do not turn the integrated graphics off"),
        "{:?}",
        item.actions
    );
    no_problems(&item);
    let desktop = snap(AMD_APU_AND_CARD);
    let item = d12(Inv(Some(&desktop)), &Telemetry::default(), &[idle_igpu()]);
    assert!(
        item.actions[0].contains("turn the integrated graphics off"),
        "{:?}",
        item.actions
    );
}

/// AR-07: an Intel desktop part in a laptop chassis (not a laptop row of the table) is not judged against Intel's
/// desktop profiles.
#[test]
fn d14_does_not_apply_to_a_laptop_chassis() {
    let base: &[(&str, &str)] = &[
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
        ("cpu.vendor", "GenuineIntel"),
    ];
    let limits = PowerLimitSummary {
        from: Timestamp::from_secs(NOW - DAY),
        to: Timestamp::from_secs(NOW),
        throttle_seconds: 3600,
        pl1_w: Some(4095.875),
        pl2_w: Some(4095.875),
        tau_s: None,
    };
    let laptop = with(base, &LAPTOP);
    let item = d14(Inv(Some(&laptop)), Some(&limits));
    assert_eq!(item.state, State::NotApplicable);
    assert!(
        item.summary.starts_with("This PC is a laptop"),
        "{}",
        item.summary
    );
    let desktop = snap(base);
    assert_eq!(
        d14(Inv(Some(&desktop)), Some(&limits)).state,
        State::Advised
    );
}

// --- AR-09: safe and complete steps ----------------------------------------------------------------------------

/// AR-09: two different kits got "enable the EXPO profile", which runs one kit on the other's profile. Now the speed
/// is set by hand to the slower kit's rating; one kit keeps the profile step.
#[test]
fn d2_with_two_different_kits_sets_the_speed_by_hand() {
    let mixed = with(
        EXPO_AT_JEDEC,
        &[("memory.1.part_number", "F5-6400J3239G32GX2-TZ5N")],
    );
    let item = d2(
        Inv(Some(&mixed)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions[0].starts_with("Set the memory speed by hand to 6000 MT/s"),
        "{:?}",
        item.actions
    );
    assert!(item.notes.iter().any(|n| n.contains("2 different kits")));
    no_problems(&item);
    let one_kit = snap(EXPO_AT_JEDEC);
    let item = d2(
        Inv(Some(&one_kit)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert!(
        item.actions[0].starts_with("Enable the EXPO profile"),
        "{:?}",
        item.actions
    );
}

/// AR-06, AR-09: Re-Size BAR was advised without the card's support or the boot mode, which Perfy does not read; a
/// Legacy (MBR) installation stops starting once CSM is off. The steps now check both first, name MBR2GPT and the
/// way back, at medium confidence.
#[test]
fn d3_checks_the_card_and_the_boot_mode_before_re_size_bar() {
    let s = snap(BAR_OFF);
    let item = d3(Inv(Some(&s)), &[]);
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    let steps = item.actions.join(" ");
    for needed in [
        "supports Resizable BAR",
        "Perfy cannot tell",
        "BIOS Mode UEFI",
        "CSM",
        "mbr2gpt /convert",
        "turn Re-Size BAR off again",
    ] {
        assert!(steps.contains(needed), "{needed} missing in {steps}");
    }
    // The checks come before the BIOS setting.
    let enable = item
        .actions
        .iter()
        .position(|a| a.starts_with("Enable Re-Size BAR"))
        .expect("enable step");
    assert_eq!(enable, 2, "{:?}", item.actions);
    no_problems(&item);
    // A card whose BAR maps its VRAM gives no step.
    let on = with(
        BAR_OFF,
        &[("gpu.0.bar_max", "16 GiB"), ("gpu.0.resizable_bar", "on")],
    );
    let item = d3(Inv(Some(&on)), &[]);
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty());
}

fn writable_path(dir: &str, acl: &str) -> Snapshot {
    snap(&[
        ("path.entries", "1"),
        ("path.001.dir", dir),
        ("path.001.acl", acl),
    ])
}

/// AR-09: D8 named fix-path-acl.ps1, a development script the package does not ship. The steps are icacls commands
/// with a backup, the undo on the parent folder and the side effect; the title names what is checked.
#[test]
fn d8_gives_icacls_steps_with_a_backup_and_an_undo() {
    let s = writable_path(
        "C:\\Tools\\bin",
        "writable by non-admins: Authenticated Users (0x001301BF)",
    );
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Advised);
    assert_eq!(RuleId::D8.title(), "PATH folder permissions");
    let steps = item.actions.join("\n");
    assert!(!steps.contains("fix-path-acl"), "{steps}");
    assert!(
        steps.contains("icacls \"C:\\Tools\\bin\" /save \"%USERPROFILE%\\perfy-path-acl-1.txt\""),
        "{steps}"
    );
    assert!(steps.contains("/inheritance:r /grant:r"), "{steps}");
    assert!(steps.contains("/remove:g \"*S-1-5-11\""), "{steps}");
    assert!(
        steps.contains("icacls \"C:\\Tools\" /restore \"%USERPROFILE%\\perfy-path-acl-1.txt\""),
        "{steps}"
    );
    assert!(steps.contains("need administrator rights"), "{steps}");
    no_problems(&item);
    // A folder in a drive root restores on the root; an untrusted owner gets the owner step.
    let s = writable_path("C:\\Tools", "writable by non-admins: owner Users");
    let steps = d8(Inv(Some(&s))).actions.join("\n");
    assert!(steps.contains("icacls \"C:\\\" /restore"), "{steps}");
    assert!(steps.contains("/setowner \"*S-1-5-32-544\""), "{steps}");
    // Administrators only: nothing to do.
    let s = writable_path("C:\\Tools\\bin", "admin-only");
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty());
}
