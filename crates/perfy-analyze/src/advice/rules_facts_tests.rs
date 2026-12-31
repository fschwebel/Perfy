//! 250 ADVICE-FACTS (AR-10, AR-11, DEC-209): facts that do not expire or are stale, D1's severity and steps, the
//! post-BIOS check and the stability watch as time-bound checks, the SoC voltage on a sustained excess, and the
//! D5, D9, D10 and D11 wording. Each change has its false-positive case and its positive case.

// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::boards::Vendor as BoardVendor;
use crate::advice::facts::{BiosRelease, CURRENT_DAYS, Fact, PlatformFacts};
use crate::advice::inputs::{DriveDay, DriveWrites};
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

// --- AR-10: facts ---------------------------------------------------------------------------------------------

/// AR-10: fixed specifications expired after 90 days like release facts; they do not expire now, release facts still
/// do (the board BIOS facts keep their age rule).
#[test]
fn fixed_specifications_do_not_expire_and_release_facts_keep_their_age() {
    let facts = PlatformFacts::builtin();
    let far = today().add_days(3 * 365);
    assert!(facts.memory.iter().all(|f| f.is_fixed() && f.valid_on(far)));
    assert!(facts.smr.iter().all(|f| f.is_fixed() && f.valid_on(far)));
    assert!(facts.slots.iter().all(|f| f.is_fixed() && f.valid_on(far)));
    assert!(
        facts.memory[0]
            .provenance()
            .contains("a fixed specification"),
        "{}",
        facts.memory[0].provenance()
    );
    assert!(facts.gpus.iter().all(|f| f.is_fixed() && f.valid_on(far)));
    assert!(facts.cpus.iter().all(|f| !f.is_fixed() && !f.valid_on(far)));
    // D2 still names the official speed years later.
    let s = snap(&[
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("memory.0.part_number", "F5-6000J3040G32GX2-FX5"),
        ("memory.0.size", "32 GiB"),
        ("memory.0.configured_speed", "4800 MT/s"),
        ("memory.1.part_number", "F5-6000J3040G32GX2-FX5"),
        ("memory.1.size", "32 GiB"),
        ("memory.1.configured_speed", "4800 MT/s"),
    ]);
    let item = d2(Inv(Some(&s)), &facts, far, &Telemetry::default());
    assert!(
        item.notes.iter().any(|n| n.contains("official 5600 MT/s")),
        "{:?}",
        item.notes
    );
}

const AMD_BOARD: &[(&str, &str)] = &[
    ("bios.version", "1.A93"),
    ("bios.date", "2026-10-01"),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.vendor", "AuthenticAMD"),
];

fn bios_fact(version: &str, date: Date) -> PlatformFacts {
    let mut f = PlatformFacts::none();
    f.bios = vec![
        Fact::new(
            BiosRelease {
                vendor: BoardVendor::Msi,
                board: "MPG X870E CARBON WIFI (MS-7E49)".to_owned(),
                version: version.to_owned(),
                date,
            },
            Date::new(2026, 9, 20).expect("valid"),
            "test source",
            None,
        )
        .valid_for(CURRENT_DAYS),
    ];
    f
}

/// AR-10: the installed BIOS 1.A93 is newer than the newest in the facts (1.A90): the fact is stale and D1 never
/// says "current"; an installed BIOS equal to the fact is current, with the fact's age; an older one is advised with
/// the fact's age in the summary.
#[test]
fn d1_reports_a_stale_bios_fact_and_states_the_facts_age() {
    let s = snap(AMD_BOARD);
    let stale = d1(
        Inv(Some(&s)),
        &bios_fact("1.A90", Date::new(2026, 8, 1).expect("valid")),
        today(),
    );
    assert_eq!(stale.state, State::InsufficientEvidence);
    assert!(
        stale
            .summary
            .contains("Perfy cannot say whether a newer release exists"),
        "{}",
        stale.summary
    );
    assert!(
        !stale.summary.contains("current as of"),
        "{}",
        stale.summary
    );
    let current = d1(
        Inv(Some(&s)),
        &bios_fact("1.A93", Date::new(2026, 10, 1).expect("valid")),
        today(),
    );
    assert_eq!(current.state, State::Ok);
    assert!(
        current
            .summary
            .contains("(recorded on 2026-09-20, 14 days ago)"),
        "{}",
        current.summary
    );
    let older = with(
        AMD_BOARD,
        &[("bios.version", "1.A50"), ("bios.date", "2025-02-14")],
    );
    let behind = d1(
        Inv(Some(&older)),
        &bios_fact("1.A93", Date::new(2026, 10, 1).expect("valid")),
        today(),
    );
    assert_eq!(behind.state, State::Advised);
    assert!(
        behind
            .summary
            .contains("the newest release for this board in the facts file (recorded on 2026-09-20, 14 days ago)"),
        "{}",
        behind.summary
    );
    no_problems(&behind);
}

// --- D1 severity and steps --------------------------------------------------------------------------------------

const RAPTOR: &[(&str, &str)] = &[
    ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.model", "0xB7"),
    ("cpu.microcode", "0x00000129"),
];

/// 250: Intel's stability fix was Info while AMD's security fix was a Warning. One rule: a microcode below a fix is a
/// Warning for both; a BIOS only older than a release is Info.
#[test]
fn d1_gives_a_microcode_fix_one_severity_on_both_vendors() {
    let intel = snap(RAPTOR);
    let item = d1(Inv(Some(&intel)), &PlatformFacts::none(), today());
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    let amd = snap(&[
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("cpu.microcode", "0x0B404027"),
    ]);
    let item = d1(Inv(Some(&amd)), &PlatformFacts::builtin(), today());
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    let older = with(
        AMD_BOARD,
        &[("bios.version", "1.A50"), ("bios.date", "2025-02-14")],
    );
    let item = d1(
        Inv(Some(&older)),
        &bios_fact("1.A93", Date::new(2026, 10, 1).expect("valid")),
        today(),
    );
    assert_eq!(item.severity, Severity::Info);
    // The KS and non-K models are named as not compared.
    let ks = snap(&[
        ("cpu.name", "14th Gen Intel(R) Core(TM) i9-14900KS"),
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.microcode", "0x00000129"),
    ]);
    let item = d1(Inv(Some(&ks)), &PlatformFacts::none(), today());
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("KS") && n.contains("non-K")),
        "{:?}",
        item.notes
    );
}

/// 250: the BitLocker step was shown with BitLocker off. It is a step when a volume is protected, absent when every
/// volume is off, and a conditional step when the state is not read; the one-way warning is always there.
#[test]
fn d1_names_bitlocker_only_when_a_volume_is_protected() {
    let older = |extra: &'static [(&'static str, &'static str)]| {
        let mut pairs: Vec<(&'static str, &'static str)> =
            vec![("bios.version", "1.A50"), ("bios.date", "2025-02-14")];
        pairs.extend_from_slice(extra);
        let s = with(AMD_BOARD, &pairs);
        d1(
            Inv(Some(&s)),
            &bios_fact("1.A93", Date::new(2026, 10, 1).expect("valid")),
            today(),
        )
        .actions
        .join(" ")
    };
    let on = older(&[("bitlocker.c", "on")]);
    assert!(
        on.contains("Before flashing, keep the BitLocker recovery key"),
        "{on}"
    );
    let off = older(&[("bitlocker.c", "off")]);
    assert!(!off.contains("BitLocker"), "{off}");
    let unknown = older(&[]);
    assert!(
        unknown.contains("If BitLocker protects a drive"),
        "{unknown}"
    );
    // Item 460: a volume the agent could not read is not known, not off.
    let one_not_known = older(&[("bitlocker.c", "off"), ("bitlocker.d", "not known")]);
    assert!(
        one_not_known.contains("If BitLocker protects a drive"),
        "{one_not_known}"
    );
    assert!(on.contains("often one-way"), "{on}");
}

// --- SoC voltage (DEC-209) --------------------------------------------------------------------------------------

fn soc(peak_volts: f64, sustained_minutes: u32) -> SocVoltageSummary {
    SocVoltageSummary {
        from: Timestamp::from_secs(NOW - 30 * DAY),
        to: Timestamp::from_secs(NOW),
        seconds: 2_000_000,
        peak_volts,
        peak_at: Timestamp::from_secs(NOW - 10 * DAY),
        recent_peak_volts: Some(peak_volts),
        sustained_minutes,
    }
}

const AM5: &[(&str, &str)] = &[("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")];

/// DEC-209: one sample above 1.30 V gave a Warning with high confidence. A brief excess is information at medium
/// confidence; a sustained one (10 s in two separate minutes) is the Warning, with the BIOS update first and AMD's
/// AM5 guidance cited; a processor that is not AM5 gets no item.
#[test]
fn the_soc_voltage_warns_only_on_a_sustained_excess_on_am5() {
    let am5 = snap(AM5);
    let brief = soc_alert(Inv(Some(&am5)), Some(&soc(1.35, 1)), None).expect("an item");
    assert_eq!(
        (brief.state, brief.severity, brief.confidence),
        (State::Ok, Severity::Info, Some(ConfidenceClass::Medium))
    );
    assert!(brief.actions.is_empty());
    let sustained = soc_alert(Inv(Some(&am5)), Some(&soc(1.35, 2)), None).expect("an item");
    assert_eq!(
        (sustained.state, sustained.severity),
        (State::Alert, Severity::Warning)
    );
    assert!(
        sustained.actions[0].starts_with("If BIOS update advises an update, do it first"),
        "{:?}",
        sustained.actions
    );
    assert!(
        sustained
            .evidence
            .iter()
            .any(|e| matches!(&e.source, Source::Fact(f) if f.contains("AM5"))),
        "{:?}",
        sustained.evidence
    );
    no_problems(&sustained);
    let am4 = snap(&[("cpu.name", "AMD Ryzen 7 5800X3D 8-Core Processor")]);
    assert!(soc_alert(Inv(Some(&am4)), Some(&soc(1.35, 5)), None).is_none());
}

// --- D5, D9, D10, D11 -------------------------------------------------------------------------------------------

/// 250: D5 was a Warning on community guidance; it is Info, names the active plan, gives the L3 in MiB and does not
/// claim that no AMD document exists.
#[test]
fn d5_is_information_names_the_plan_and_the_l3_in_mib() {
    let s = snap(&[
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
        ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ("power.plan", "My Balanced copy"),
        ("x3d.service", "running"),
        ("x3d.driver", "1.0.0.12"),
        ("game_mode", "on"),
    ]);
    let item = d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert!(
        item.actions[0].contains("\"My Balanced copy\""),
        "{:?}",
        item.actions
    );
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value.starts_with("96 MiB, 32 MiB")),
        "{:?}",
        item.evidence
    );
    assert!(
        item.notes.iter().all(|n| !n.contains("was found")),
        "{:?}",
        item.notes
    );
}

/// 250: D9 moved modules before the manual was checked; the manual comes first, with an anti-static note.
#[test]
fn d9_puts_the_manual_first_and_names_static() {
    let s = snap(&[
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("memory.0.locator", "DIMMA1"),
        ("memory.0.bank", "P0 CHANNEL A"),
        ("memory.1.locator", "DIMMB1"),
        ("memory.1.bank", "P0 CHANNEL B"),
        ("memory.slot.0.locator", "DIMMA1"),
        ("memory.slot.0.bank", "P0 CHANNEL A"),
        ("memory.slot.0.populated", "yes"),
        ("memory.slot.1.locator", "DIMMA2"),
        ("memory.slot.1.bank", "P0 CHANNEL A"),
        ("memory.slot.1.populated", "no"),
        ("memory.slot.2.locator", "DIMMB1"),
        ("memory.slot.2.bank", "P0 CHANNEL B"),
        ("memory.slot.2.populated", "yes"),
        ("memory.slot.3.locator", "DIMMB2"),
        ("memory.slot.3.bank", "P0 CHANNEL B"),
        ("memory.slot.3.populated", "no"),
    ]);
    let item = super::super::slots::d9(Inv(Some(&s)), &PlatformFacts::builtin(), today());
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.actions[0].starts_with("Confirm in the board manual"),
        "{:?}",
        item.actions
    );
    assert!(
        item.notes.iter().any(|n| n.contains("static")),
        "{:?}",
        item.notes
    );
    no_problems(&item);
}

/// 250 (AR-11): a Dell consumer model ships SupportAssist, which Perfy does not look for: no advice that never
/// clears, a note; a Dell business model without Dell Command | Update is advised.
#[test]
fn d10_gives_a_note_for_a_tool_perfy_cannot_see() {
    let consumer = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.product", "Inspiron 16 5640"),
        ("oemtool.dell.dcu", "absent"),
    ]);
    let item = super::super::oemtool::d10(Inv(Some(&consumer)), &PlatformFacts::none(), today());
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(item.actions.is_empty());
    assert!(
        item.notes.iter().any(|n| n.contains("SupportAssist")),
        "{:?}",
        item.notes
    );
    let business = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.product", "Latitude 7450"),
        ("oemtool.dell.dcu", "absent"),
    ]);
    let item = super::super::oemtool::d10(Inv(Some(&business)), &PlatformFacts::none(), today());
    assert_eq!(item.state, State::Advised, "{}", item.summary);
}

/// 250 (AR-11): D11 named USB and virtual disks in its notes; they are left out. "No slowdown" is at the confidence of
/// "slowdown".
#[test]
fn d11_leaves_out_removable_disks() {
    let s = snap(&[
        ("disk.0.model", "USB Stick"),
        ("disk.0.bus", "usb"),
        ("disk.1.model", "Msft Virtual Disk"),
        ("disk.1.bus", "virtual"),
    ]);
    let t = Telemetry {
        drive_writes: ["USB Stick", "Msft Virtual Disk"]
            .iter()
            .map(|m| DriveWrites {
                model: (*m).to_owned(),
                days: vec![DriveDay {
                    day: Timestamp::from_secs(NOW - DAY),
                    fill: Some(0.5),
                    long_write_rates: Vec::new(),
                }],
                latest_fill: None,
                not_read: Vec::new(),
            })
            .collect(),
        ..Telemetry::default()
    };
    let item = super::super::ssd::d11(Inv(Some(&s)), &t);
    assert!(
        item.notes
            .iter()
            .all(|n| !n.contains("USB Stick") && !n.contains("Virtual")),
        "{:?}",
        item.notes
    );
}

/// 273 (BC-2952): a USB stick that wrote during the window and is not connected now has no bus fact in the current
/// inventory; it is left out as well, while the drive of the inventory is still judged.
#[test]
fn d11_leaves_out_a_drive_no_longer_connected() {
    let s = snap(&[("disk.0.model", "Internal Drive"), ("disk.0.bus", "nvme")]);
    let t = Telemetry {
        drive_writes: ["USB Stick", "Internal Drive"]
            .iter()
            .map(|m| DriveWrites {
                model: (*m).to_owned(),
                days: vec![DriveDay {
                    day: Timestamp::from_secs(NOW - DAY),
                    fill: Some(0.5),
                    long_write_rates: Vec::new(),
                }],
                latest_fill: None,
                not_read: Vec::new(),
            })
            .collect(),
        ..Telemetry::default()
    };
    let item = super::super::ssd::d11(Inv(Some(&s)), &t);
    let text = format!("{} {:?} {:?}", item.summary, item.notes, item.evidence);
    assert!(!text.contains("USB Stick"), "{text}");
    assert!(text.contains("Internal Drive"), "{text}");
}

/// BC-2952 (item 302): a connected drive whose inventory model holds a whitespace run (`disk.0.model` keeps the
/// descriptor's double space, its entity key collapses it) is judged with its class; it was left out as no longer
/// connected, its model compared whole.
#[test]
fn d11_finds_a_drive_whose_inventory_model_holds_a_double_space() {
    let s = snap(&[
        ("disk.0.model", "Internal  Drive"),
        ("disk.0.bus", "nvme"),
        ("disk.0.class", "nvme"),
        ("disk.1.model", "Other Drive"),
    ]);
    let t = Telemetry {
        drive_writes: vec![DriveWrites {
            model: "Internal Drive".to_owned(),
            days: vec![DriveDay {
                day: Timestamp::from_secs(NOW - DAY),
                fill: Some(0.5),
                long_write_rates: Vec::new(),
            }],
            latest_fill: None,
            not_read: Vec::new(),
        }],
        ..Telemetry::default()
    };
    let item = super::super::ssd::d11(Inv(Some(&s)), &t);
    let text = format!("{} {:?} {:?}", item.summary, item.notes, item.evidence);
    assert!(text.contains("Internal Drive"), "{text}");
    assert!(
        text.contains("disk.0.class"),
        "judged with its class: {text}"
    );
}

/// 273: without disks in the inventory (an inventory not read yet), no drive is left out for its absence.
#[test]
fn d11_without_inventory_disks_judges_every_drive() {
    let s = snap(&[("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")]);
    let t = Telemetry {
        drive_writes: vec![DriveWrites {
            model: "Some Drive".to_owned(),
            days: vec![DriveDay {
                day: Timestamp::from_secs(NOW - DAY),
                fill: Some(0.5),
                long_write_rates: Vec::new(),
            }],
            latest_fill: None,
            not_read: Vec::new(),
        }],
        ..Telemetry::default()
    };
    let item = super::super::ssd::d11(Inv(Some(&s)), &t);
    let text = format!("{} {:?} {:?}", item.summary, item.notes, item.evidence);
    assert!(text.contains("Some Drive"), "{text}");
}
