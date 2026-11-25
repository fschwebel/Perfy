//! CS-C2: D1's Intel microcode check (CS-D6) and D5's scope on single-CCD X3D parts and the 9950X3D2
//! (cpu-support.md §7.2), from the CPU facts table and the inventory's L3 size per CCD.

use super::*;
use crate::advice::boards::Vendor as BoardVendor;
use crate::advice::facts::{BiosRelease, CURRENT_DAYS, Fact, PlatformFacts};
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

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

// --- D1, Intel microcode ----------------------------------------------------------------------------------

/// A Z790 board on its newest BIOS (a fact as of 2026-10-03), so that only the microcode decides.
fn intel_board() -> PlatformFacts {
    PlatformFacts {
        bios: vec![
            Fact::new(
                BiosRelease {
                    vendor: BoardVendor::Asus,
                    board: "PRIME Z790-A WIFI".to_owned(),
                    version: "1836".to_owned(),
                    date: Date::new(2026, 5, 8).expect("valid"),
                },
                Date::new(2026, 10, 3).expect("valid"),
                "test source",
                None,
            )
            .valid_for(CURRENT_DAYS),
        ],
        ..PlatformFacts::builtin()
    }
}

const RAPTOR: &[(&str, &str)] = &[
    ("bios.date", "2026-05-08"),
    ("bios.version", "1836"),
    ("board.manufacturer", "ASUSTeK COMPUTER INC."),
    ("board.product", "PRIME Z790-A WIFI"),
    ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.model", "0xB7"),
    ("cpu.microcode", "0x0000012B"),
];

#[test]
fn d1_advises_the_bios_with_intels_fix_below_it_as_a_warning() {
    let s = snap(RAPTOR);
    let item = d1(Inv(Some(&s)), &intel_board(), today());
    assert_eq!(item.state, State::Advised);
    assert_eq!(
        item.severity,
        Severity::Warning,
        "250: one severity for both vendors; the caveat lowers the confidence"
    );
    assert_eq!(
        item.confidence,
        Some(ConfidenceClass::Medium),
        "the fix carries a caveat"
    );
    assert_eq!(
        item.summary,
        "The installed BIOS is not older than 1836 dated 2026-05-08, the newest release for this board in the \
         facts file (recorded on 2026-10-03, 1 day ago), but the processor runs microcode 0x12B, older than 0x12F, \
         the revision Intel released for 13th and 14th generation desktop processors to stop a voltage increase \
         that can make them unstable over time: update the BIOS once a newer release is published."
    );
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value.starts_with("0x0000012F") && e.value.contains("unverified")),
        "{:?}",
        item.evidence
    );
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value.starts_with("Core i9-13900K (Raptor Lake"))
    );
    let texts = item.actions.join(" ");
    assert!(
        texts.contains("Intel PTT") && texts.contains("XMP") && texts.contains("VT-x"),
        "{texts}"
    );
    assert!(
        !texts.contains("AMD") && !texts.contains("EXPO") && !texts.contains("SVM"),
        "{texts}"
    );
    no_problems(&item);
}

#[test]
fn d1_is_ok_at_intels_fix_with_a_current_bios() {
    let s = with(RAPTOR, &[("cpu.microcode", "0x0000012F")]);
    let item = d1(Inv(Some(&s)), &intel_board(), today());
    assert_eq!(item.state, State::Ok);
    no_problems(&item);
}

#[test]
fn d1_applies_no_intel_fix_outside_its_models() {
    // A 12th generation part: no fact covers it; the current BIOS decides.
    let alder = with(
        RAPTOR,
        &[
            ("cpu.name", "12th Gen Intel(R) Core(TM) i5-12400F"),
            ("cpu.model", "0x97"),
            ("cpu.microcode", "0x00000010"),
        ],
    );
    let item = d1(Inv(Some(&alder)), &intel_board(), today());
    assert_eq!(item.state, State::Ok);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("Intel's 2024 fix concerns")),
        "{:?}",
        item.notes
    );
    // A model of the table on another die (CPUID model): no fact applies.
    let other_die = with(RAPTOR, &[("cpu.model", "0x97")]);
    let item = d1(Inv(Some(&other_die)), &intel_board(), today());
    assert_eq!(item.state, State::Ok);
    assert!(
        item.notes.iter().any(|n| n.contains("CPUID model 0x97")),
        "{:?}",
        item.notes
    );
    // cpu.vendor names AMD: the Intel row is not used.
    let wrong_vendor = with(RAPTOR, &[("cpu.vendor", "AuthenticAMD")]);
    let item = d1(Inv(Some(&wrong_vendor)), &intel_board(), today());
    assert_ne!(item.state, State::Advised);
    for i in [alder, other_die, wrong_vendor] {
        no_problems(&d1(Inv(Some(&i)), &intel_board(), today()));
    }
}

/// 221c (cpu-support.md §1.2): a 13th generation laptop processor is not in Intel's 2024 microcode group, and the
/// BIOS steps of a laptop name no memory profile, Re-Size BAR or fan curves.
#[test]
fn d1_on_a_laptop_processor_applies_no_desktop_fix_and_no_desktop_bios_steps() {
    let laptop = snap(RAPTOR_LAPTOP);
    let item = d1(Inv(Some(&laptop)), &intel_board(), today());
    assert_eq!(
        item.state,
        State::Ok,
        "no microcode group: the BIOS decides"
    );
    assert!(
        item.notes.iter().any(|n| n.contains(
            "Intel's 2024 fix concerns only 13th and 14th generation Core desktop processors"
        ) && n.contains("this processor is not one of them")),
        "{:?}",
        item.notes
    );
    // An older BIOS: the flash steps are a laptop's.
    let older = with(
        RAPTOR_LAPTOP,
        &[("bios.date", "2025-01-02"), ("bios.version", "1602")],
    );
    let item = d1(Inv(Some(&older)), &intel_board(), today());
    assert_eq!(item.state, State::Advised);
    let texts = item.actions.join(" ");
    assert!(texts.contains("VT-x"), "{texts}");
    assert!(
        !texts.contains("XMP") && !texts.contains("Re-Size BAR") && !texts.contains("fan curves"),
        "{texts}"
    );
    no_problems(&item);
}

/// [`RAPTOR`]'s board facts with a 13th generation laptop processor (CPUID model 0xBA, outside the D1 group).
const RAPTOR_LAPTOP: &[(&str, &str)] = &[
    ("bios.date", "2026-05-08"),
    ("bios.version", "1836"),
    ("board.manufacturer", "ASUSTeK COMPUTER INC."),
    ("board.product", "PRIME Z790-A WIFI"),
    ("cpu.name", "13th Gen Intel(R) Core(TM) i7-1365U"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.model", "0xBA"),
    ("cpu.microcode", "0x00000010"),
];

#[test]
fn d1_without_the_intel_microcode_concludes_nothing_from_it() {
    let s = with(RAPTOR, &[("cpu.microcode", "")]);
    let item = d1(Inv(Some(&s)), &intel_board(), today());
    assert_ne!(item.state, State::Advised);
    assert!(item.missing.contains(&"inventory cpu.microcode".to_owned()));
    let s = with(RAPTOR, &[("cpu.microcode", "zz"), ("cpu.model", "B7h")]);
    let item = d1(Inv(Some(&s)), &intel_board(), today());
    assert_ne!(item.state, State::Advised);
    assert!(
        item.missing
            .contains(&"a parsable inventory cpu.model".to_owned())
    );
}

// --- D5 scope ---------------------------------------------------------------------------------------------

/// The summary as `evaluate` gives it: with the certainty sentence of writing rule d (#42) last.
fn full(item: &Item) -> String {
    match item.certainty() {
        Some(c) => format!("{} {c}", item.summary),
        None => item.summary.clone(),
    }
}

#[test]
fn d5_does_not_apply_to_a_single_ccd_x3d_and_says_why() {
    let table = snap(&[("cpu.name", "AMD Ryzen 7 9800X3D 8-Core Processor")]);
    let item = d5(Inv(Some(&table)), &[], Timestamp::from_secs(NOW));
    assert_eq!(
        (item.state, item.confidence),
        (State::NotApplicable, Some(ConfidenceClass::High))
    );
    assert_eq!(
        full(&item),
        "V-Cache is on every core of the Ryzen 7 9800X3D: Windows needs no core preference, so there is nothing to \
         set. Confidence high: the processor's specification gives its only core chiplet 96 MiB of L3."
    );
    let measured = snap(&[
        ("cpu.name", "AMD Ryzen 7 9800X3D 8-Core Processor"),
        ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
    ]);
    let item = d5(Inv(Some(&measured)), &[], Timestamp::from_secs(NOW));
    assert_eq!(item.state, State::NotApplicable);
    assert!(
        full(&item).ends_with(
            "Confidence high: its only core chiplet has 96 MiB of L3, read from Windows."
        ),
        "{}",
        item.summary
    );
    assert!(item.inventory_keys().any(|k| k == "cpu.pkg0.ccd0.l3_bytes"));
    no_problems(&item);
}

#[test]
fn d5_does_not_apply_to_v_cache_on_both_ccds() {
    let s = snap(&[
        ("cpu.name", "AMD Ryzen 9 9950X3D2 16-Core Processor"),
        ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
        ("cpu.pkg0.ccd1.l3_bytes", "100663296"),
    ]);
    let item = d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW));
    assert_eq!(item.state, State::NotApplicable);
    assert_eq!(
        full(&item),
        "V-Cache is on both core chiplets (CCDs) of the Ryzen 9 9950X3D2: Windows needs no preference between \
         them, so there is nothing to set. Confidence high: each core chiplet has 96 MiB of L3, read from Windows."
    );
    let table = snap(&[("cpu.name", "AMD Ryzen 9 9950X3D2 16-Core Processor")]);
    let item = d5(Inv(Some(&table)), &[], Timestamp::from_secs(NOW));
    assert!(
        full(&item).ends_with("gives each core chiplet 96 MiB of L3."),
        "{}",
        full(&item)
    );
    no_problems(&item);
}

#[test]
fn d5_takes_the_measured_layout_of_a_model_outside_the_table() {
    let one_of_two = snap(&[
        ("cpu.name", "AMD Ryzen 9 9990X3D"),
        ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
        ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
    ]);
    let item = d5(Inv(Some(&one_of_two)), &[], Timestamp::from_secs(NOW));
    assert_eq!(
        item.state,
        State::InsufficientEvidence,
        "the configuration check runs"
    );
    assert!(
        item.missing.contains(&"inventory power.plan".to_owned()),
        "{:?}",
        item.missing
    );
    let only = snap(&[
        ("cpu.name", "AMD Ryzen 5 9600X3D"),
        ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
    ]);
    let item = d5(Inv(Some(&only)), &[], Timestamp::from_secs(NOW));
    assert_eq!(item.state, State::NotApplicable);
    assert!(
        item.summary.contains("every core of the processor"),
        "{}",
        item.summary
    );
    no_problems(&item);
}

#[test]
fn d5_lacks_evidence_for_an_unknown_x3d_without_l3_sizes() {
    for l3 in [None, Some("-1"), Some("lots")] {
        let mut pairs = vec![("cpu.name", "AMD Ryzen 5 1234X3D")];
        if let Some(v) = l3 {
            pairs.push(("cpu.pkg0.ccd0.l3_bytes", v));
        }
        let item = d5(Inv(Some(&snap(&pairs))), &[], Timestamp::from_secs(NOW));
        assert_eq!(item.state, State::InsufficientEvidence, "{l3:?}");
        assert_eq!(
            item.missing,
            [
                "the CCD layout of 1234X3D (not in the CPU facts table, and no L3 size per CCD in the inventory)"
            ]
        );
        assert!(
            item.summary.contains("did not report the L3 cache size"),
            "{l3:?}: {}",
            item.summary
        );
        no_problems(&item);
    }
}

#[test]
fn d5_says_the_l3_sizes_read_when_they_show_no_v_cache() {
    let cases: [(&[&str], &str); 3] = [
        (
            &["33554432", "33554432"],
            "Windows reports 32 MiB of L3 on each core chiplet (CCD): no core chiplet with 3D V-Cache",
        ),
        (
            &["33554432"],
            "Windows reports 32 MiB of L3 on its only core chiplet (CCD): no core chiplet with 3D V-Cache",
        ),
        (
            &["33554432", "16777216"],
            "Windows reports L3 sizes of 32 MiB, 16 MiB on its core chiplets (CCDs): no core chiplet with 3D \
             V-Cache",
        ),
    ];
    for (sizes, expected) in cases {
        let keys = ["cpu.pkg0.ccd0.l3_bytes", "cpu.pkg0.ccd1.l3_bytes"];
        let mut pairs = vec![("cpu.name", "AMD Ryzen 5 1234X3D")];
        pairs.extend(keys.iter().copied().zip(sizes.iter().copied()));
        let item = d5(Inv(Some(&snap(&pairs))), &[], Timestamp::from_secs(NOW));
        assert_eq!(item.state, State::InsufficientEvidence, "{sizes:?}");
        assert!(
            item.summary.contains(expected),
            "{sizes:?}: {}",
            item.summary
        );
        assert!(!item.summary.contains("did not report"), "{}", item.summary);
        assert!(
            item.missing
                .iter()
                .all(|m| m.contains("shows no V-Cache layout") && !m.contains("no L3 size")),
            "{:?}",
            item.missing
        );
        assert!(item.inventory_keys().any(|k| k == "cpu.pkg0.ccd0.l3_bytes"));
        no_problems(&item);
    }
}

#[test]
fn d5_keeps_the_v_cache_card_of_a_measured_v_cache_ccd() {
    let s = snap(&[
        ("cpu.name", "AMD Ryzen 5 1234X3D"),
        ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
    ]);
    let item = d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW));
    assert_eq!(item.state, State::NotApplicable);
    assert!(
        item.summary.starts_with("V-Cache is on every core"),
        "{}",
        item.summary
    );
}

#[test]
fn d5_keeps_the_configuration_check_of_a_v_cache_ccd_of_two() {
    let base: &[(&str, &str)] = &[
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("power.plan", "Balanced"),
        ("x3d.service", "running"),
        ("x3d.driver", "1.0.0.12"),
        ("game_mode", "on"),
    ];
    let table = d5(Inv(Some(&snap(base))), &[], Timestamp::from_secs(NOW));
    let measured = with(
        base,
        &[
            ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
            ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ],
    );
    let measured = d5(Inv(Some(&measured)), &[], Timestamp::from_secs(NOW));
    assert_eq!(table.state, State::Ok);
    assert_eq!(
        (measured.state, &measured.summary),
        (State::Ok, &table.summary)
    );
    assert!(
        !table
            .evidence
            .iter()
            .any(|e| matches!(&e.source, Source::Fact(_))),
        "this machine's card cites no new fact"
    );
}
