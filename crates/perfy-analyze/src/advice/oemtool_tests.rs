//! D10 on Dell, HP and Lenovo systems: missing, outdated and current tools, and machines of other makers. The OEM
//! system facts are an inline `oem.tsv` and the minimums a fixed list as of 2026-10-06, so the tests do not depend
//! on a refresh of the committed facts.

#![allow(clippy::indexing_slicing)]

use super::*;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-06T12:00:00Z.
const NOW: i64 = 1_791_288_000;

const OEM: &str = "# as_of\tDell\t2026-10-06\tDell catalog\n\
                   # as_of\tHP\t2026-10-06\tHP catalog\n\
                   # as_of\tLenovo\t2026-10-06\tLenovo catalog\n\
                   vendor\tkey\tmodel\tbios_version\tbios_date\tsource\n\
                   Dell\t0A1F\tLatitude 7420\t1.20.0\t2026-05-14\tdownloads.dell.com\n\
                   HP\t8870\tHP ZBook Fury 15 G8 Mobile Workstation PC\t01.25.00\t2026-06-12\tftp.hp.com\n\
                   Lenovo\t21AH\tThinkPad T14 Gen 3\t1.48_1.28\t2026-07-01\tdownload.lenovo.com\n\
                   Lenovo\t82XV\tLegion Pro 5 16IRX8\t1.10_1.05\t2026-06-01\tdownload.lenovo.com\n";

fn day(days_after_as_of: i64) -> Date {
    Date::new(2026, 10, 6)
        .expect("valid")
        .add_days(days_after_as_of)
}

fn as_of() -> Date {
    day(0)
}

fn facts() -> PlatformFacts {
    PlatformFacts {
        oem: oem::parse(OEM).expect("parses"),
        tools: builtin_minimums(),
        ..PlatformFacts::none()
    }
}

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

/// A Dell Latitude 7420 with a current BIOS and Dell Command | Update `dcu`.
fn dell(dcu: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0A1F"),
        // 250: a business model, whose tool is Dell Command | Update.
        ("system.product", "Latitude 7450"),
        ("bios.version", "1.20.0"),
        ("bios.date", "2026-05-14"),
        ("oemtool.dell.dcu", dcu),
    ])
}

fn d10_of(s: &Snapshot) -> Item {
    d10(Inv(Some(s)), &facts(), as_of())
}

// --- Versions ---------------------------------------------------------------------------------------------

#[test]
fn versions_parse_as_one_to_four_decimal_components() {
    assert_eq!(parse_version("5.7.1.0"), Some(vec![5, 7, 1, 0]));
    assert_eq!(parse_version(" 9.11 "), Some(vec![9, 11]));
    assert_eq!(parse_version("10"), Some(vec![10]));
    for bad in [
        "",
        "present",
        "absent",
        "5..1",
        "5.7.1.0.2",
        "5.7a",
        "-1",
        "1.9999999999",
        // Ten digits that fit in a u32, and a sign: not a component.
        "1.1234567890",
        "5.+7",
    ] {
        assert_eq!(parse_version(bad), None, "{bad:?}");
    }
}

#[test]
fn missing_components_count_as_zero() {
    assert!(is_below(&[5, 7, 0, 99], &[5, 7, 1]));
    assert!(!is_below(&[5, 7, 1, 0], &[5, 7, 1]));
    assert!(!is_below(&[5, 7, 1], &[5, 7, 1, 0]));
    assert!(is_below(&[9, 9, 5, 1], &[9, 11]));
    assert!(!is_below(&[9, 11], &[9, 11, 0, 0]));
    assert!(!is_below(&[10], &[9, 11]));
}

#[test]
fn model_lines_tell_business_from_consumer() {
    for (model, want) in [
        ("HP EliteBook 840 G9 Notebook PC", Line::Business),
        ("HP ProDesk 400 G7 Microtower PC", Line::Business),
        ("HP Pro Mini 400 G9 Desktop PC", Line::Business),
        ("HP ZBook Fury 15 G8 Mobile Workstation PC", Line::Business),
        ("HP Z2 Tower G9 Workstation Desktop PC", Line::Business),
        ("HP Pavilion Laptop 15-eg0xxx", Line::Consumer),
        ("OMEN by HP Laptop 16-xf0xxx", Line::Consumer),
        ("HP ENVY x360 Convertible 13-bf0xxx", Line::Consumer),
        ("", Line::Unknown),
    ] {
        assert_eq!(hp_line(model), want, "{model:?}");
    }
    assert_eq!(lenovo_line("ThinkPad T14 Gen 3"), Line::Business);
    assert_eq!(lenovo_line("ThinkCentre M75q Gen 2"), Line::Business);
    assert_eq!(lenovo_line("Legion Pro 5 16IRX8"), Line::Consumer);
    assert_eq!(lenovo_line(" "), Line::Unknown);
}

// --- Other makers and missing inputs ----------------------------------------------------------------------

#[test]
fn a_system_of_another_maker_is_not_applicable() {
    let s = snap(&[
        ("system.manufacturer", "Micro-Star International Co., Ltd."),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ]);
    let i = d10_of(&s);
    assert_eq!(i.state, State::NotApplicable);
    assert!(i.actions.is_empty());
}

#[test]
fn without_a_system_manufacturer_nothing_is_concluded() {
    let i = d10(Inv(None), &facts(), as_of());
    assert_eq!(i.state, State::InsufficientEvidence);
    assert_eq!(i.missing, ["inventory system.manufacturer"]);
}

#[test]
fn an_oem_snapshot_without_the_tool_keys_lacks_evidence() {
    let s = snap(&[
        ("system.manufacturer", "HP"),
        ("oemtool.error", "access denied"),
    ]);
    let i = d10_of(&s);
    assert_eq!(i.state, State::InsufficientEvidence);
    assert_eq!(i.missing, ["inventory oemtool.hp.hpsa"]);
    assert!(i.inventory_keys().any(|k| k == "oemtool.error"));
}

// --- Dell ------------------------------------------------------------------------------------------------

#[test]
fn dell_without_dcu_is_advised_to_install_it_with_medium_confidence() {
    let i = d10_of(&dell("absent"));
    assert_eq!(i.state, State::Advised);
    assert_eq!(i.severity, Severity::Info);
    assert_eq!(i.confidence, Some(ConfidenceClass::Medium));
    assert_eq!(
        i.actions,
        [
            "Install Dell Command | Update from Dell's support site to receive BIOS and driver updates."
        ]
    );
}

#[test]
fn an_outdated_oem_bios_raises_the_confidence_of_the_install_advice() {
    let s = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0A1F"),
        ("system.product", "Latitude 7450"),
        ("bios.version", "1.18.0"),
        ("bios.date", "2026-01-10"),
        ("oemtool.dell.dcu", "absent"),
    ]);
    let i = d10_of(&s);
    assert_eq!(i.state, State::Advised);
    assert_eq!(i.confidence, Some(ConfidenceClass::High));
    assert!(i.summary.contains("the BIOS is older"), "{}", i.summary);
    assert!(
        i.evidence
            .iter()
            .any(|e| e.value.starts_with("1.20.0 dated 2026-05-14")),
        "{:?}",
        i.evidence
    );
}

/// A BIOS dated after the listed release is not behind it, though its version is not the listed one.
#[test]
fn an_oem_bios_newer_than_the_listed_release_is_not_behind() {
    let s = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0A1F"),
        ("system.product", "Latitude 7450"),
        ("bios.version", "1.21.0"),
        ("bios.date", "2026-06-02"),
        ("oemtool.dell.dcu", "absent"),
    ]);
    let i = d10_of(&s);
    assert_eq!(i.confidence, Some(ConfidenceClass::Medium));
    assert!(!i.summary.contains("the BIOS is older"), "{}", i.summary);
}

#[test]
fn dell_with_dcu_below_the_advisory_minimum_is_advised_to_update_it() {
    let i = d10_of(&dell("5.4.0.0"));
    assert_eq!(i.state, State::Advised);
    assert_eq!(i.severity, Severity::Warning);
    assert_eq!(i.confidence, Some(ConfidenceClass::High));
    // Item 383 (T2-48): the summary states the finding, and the advisory is named as what it is.
    assert_eq!(
        i.summary,
        "Dell Command | Update 5.4.0.0 is older than 5.7.1, the first version with the fixes of Dell security \
         advisory DSA-2026-309."
    );
    assert!(i.actions[0].starts_with("Update Dell Command | Update"));
    assert!(
        i.actions[0]
            .contains(": Dell security advisory DSA-2026-309 affects the versions before 5.7.1."),
        "{}",
        i.actions[0]
    );
    // Item 383 (T2-27): the reason names what was compared, and how the tool was found.
    assert_eq!(
        i.why.as_deref(),
        Some(
            "the tools are looked for at their install paths, and their versions read from their program files; the \
             version of Dell Command | Update is compared with the minimum in the facts file"
        )
    );
}

/// Item 383 (T2-27): no minimum in the facts file, an unreadable version and a partial reading are named in the
/// reason, not hidden behind "compared with the facts file".
#[test]
fn the_reason_names_a_tool_without_a_minimum_an_unread_version_and_a_partial_reading() {
    let i = d10_of(&lenovo("21AHCTO1WW", "5.08.03.59", "4.1.30.0"));
    assert_eq!(i.state, State::Ok, "{i:?}");
    assert_eq!(
        i.why.as_deref(),
        Some(
            "the tools are looked for at their install paths, and their versions read from their program files; no \
             minimum version is known for Lenovo System Update and Lenovo Vantage"
        )
    );
    let i = d10_of(&dell("present"));
    assert!(
        i.why.as_deref().is_some_and(
            |w| w.ends_with("; the version of Dell Command | Update could not be read")
        ),
        "{:?}",
        i.why
    );
    let i = d10_of(&dell_with_error(
        "5.4.0.0",
        "oemtool.dell.dcu: one path not checked, an earlier read still waiting",
    ));
    assert_eq!(i.confidence, Some(ConfidenceClass::Medium));
    assert!(
        i.why.as_deref().is_some_and(
            |w| w.ends_with("; not every folder of Dell Command | Update could be read")
        ),
        "{:?}",
        i.why
    );
}

/// Item 383 (T2-25): Dell's names since January 2025: Dell Pro and Dell Pro Max are business models (Dell Command |
/// Update, which Perfy sees), Dell with a size, Plus or Premium consumer models.
#[test]
fn dell_lines_include_the_names_of_2025() {
    for (product, want) in [
        ("Latitude 7450", Line::Business),
        ("Dell Pro 14 PC14250", Line::Business),
        ("Dell Pro Max 16 MC16250", Line::Business),
        ("Dell 14 Plus DB14250", Line::Consumer),
        ("Dell 16 DC16250", Line::Consumer),
        ("Dell Premium 14", Line::Consumer),
        ("Inspiron 16 5640", Line::Consumer),
        ("Dell G15 5530", Line::Consumer),
        ("G15 5530", Line::Consumer),
        ("G16 7630", Line::Consumer),
        ("Dell System", Line::Unknown),
        ("", Line::Unknown),
    ] {
        assert_eq!(dell_line(product), want, "{product:?}");
    }
    // A Dell Pro without Dell Command | Update is advised to install it, not passed as a tool Perfy cannot see.
    let s = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.product", "Dell Pro 14 PC14250"),
        ("oemtool.dell.dcu", "absent"),
    ]);
    let i = d10_of(&s);
    assert_eq!(i.state, State::Advised, "{i:?}");
    assert_eq!(
        i.summary,
        "Perfy found no Dell update tool in the folders it installs to."
    );
}

#[test]
fn dell_with_a_current_dcu_is_ok() {
    let i = d10_of(&dell("5.7.2.0"));
    assert_eq!(i.state, State::Ok);
    assert_eq!(i.summary, "Dell Command | Update is installed.");
    assert!(i.notes.is_empty(), "{:?}", i.notes);
}

#[test]
fn an_old_minimum_still_flags_an_older_tool_but_only_qualifies_a_newer_one() {
    let s = dell("5.4.0.0");
    let late = day(400);
    assert_eq!(d10(Inv(Some(&s)), &facts(), late).state, State::Advised);
    let ok = d10(Inv(Some(&dell("5.7.1.0"))), &facts(), late);
    assert_eq!(ok.state, State::Ok);
    assert!(
        ok.notes
            .iter()
            .any(|n| n.contains("a later advisory may raise it")),
        "{:?}",
        ok.notes
    );
}

#[test]
fn an_unreadable_version_is_present_but_not_compared() {
    let i = d10_of(&dell("present"));
    assert_eq!(i.state, State::Ok);
    assert!(
        i.notes.iter().any(|n| n.contains("could not be read")),
        "{:?}",
        i.notes
    );
}

/// A Dell as [`dell`], with `oemtool.error` = `error`.
fn dell_with_error(dcu: &str, error: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0A1F"),
        ("bios.version", "1.20.0"),
        ("bios.date", "2026-05-14"),
        ("oemtool.dell.dcu", dcu),
        ("oemtool.error", error),
    ])
}

/// OEM-SR-01 (BC-2880): a low version found while another folder of the same tool was not read is partial
/// evidence; D10 notes it and never advises "Update".
#[test]
fn a_low_version_with_a_folder_not_checked_gives_a_note_and_no_update() {
    let i = d10_of(&dell_with_error(
        "5.4.0.0",
        "oemtool.dell.dcu: one path not checked, an earlier read still waiting",
    ));
    assert!(
        i.state == State::Ok
            && i.actions.is_empty()
            && !i.summary.starts_with("Update")
            && i.confidence == Some(ConfidenceClass::Medium)
            && i.notes.iter().any(|n| n.contains(
                "did not read every folder it may be installed in (one path not checked, an earlier read still \
                 waiting)"
            ))
            && i.inventory_keys().any(|k| k == "oemtool.error"),
        "{i:?}"
    );
}

/// OEM-SR-01: an `oemtool.error` entry that names another tool leaves the comparison of this one as it is.
#[test]
fn an_error_naming_another_tool_does_not_hold_back_the_update() {
    let i = d10_of(&dell_with_error(
        "5.4.0.0",
        "oemtool.dell.dcux: not checked, a timeout",
    ));
    assert!(
        i.state == State::Advised
            && i.summary
                .starts_with("Dell Command | Update 5.4.0.0 is older than 5.7.1"),
        "{i:?}"
    );
}

// --- HP ---------------------------------------------------------------------------------------------------

fn hp(product: &str, hpsa: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "HP"),
        ("system.product", product),
        ("oemtool.hp.hpsa", hpsa),
    ])
}

#[test]
fn an_hp_consumer_model_without_hpsa_is_advised_to_install_it() {
    let i = d10_of(&hp("HP Pavilion Laptop 15-eg0xxx", "absent"));
    assert_eq!(i.state, State::Advised);
    assert_eq!(
        i.actions,
        ["Install HP Support Assistant from HP's support site to receive BIOS and driver updates."]
    );
    assert!(i.notes.is_empty());
}

#[test]
fn an_hp_business_model_is_pointed_to_hp_image_assistant_with_a_note() {
    let i = d10_of(&hp("HP EliteBook 840 G9 Notebook PC", "absent"));
    // 250 (AR-11): Perfy cannot see HP Image Assistant, so no advice that never clears: information with notes.
    assert_eq!(i.state, State::Ok);
    assert!(i.actions.is_empty());
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with("If no update tool is installed: Install HP Image Assistant")),
        "{:?}",
        i.notes
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n.contains("cannot detect HP Image Assistant")),
        "{:?}",
        i.notes
    );
    // Item 383 (T2-26): no advice is given, so no "ignore this advice"; the summary names the tool.
    assert!(
        !i.notes.iter().any(|n| n.contains("Ignore")),
        "{:?}",
        i.notes
    );
    assert_eq!(
        i.summary,
        "Perfy found no HP update tool in the folders it installs to; HP's business models use HP Image Assistant, \
         which Perfy cannot detect."
    );
}

#[test]
fn hp_with_an_old_hpsa_is_advised_to_update_with_the_caveated_fact() {
    let i = d10_of(&hp("HP Pavilion Laptop 15-eg0xxx", "9.10.42.0"));
    assert_eq!(i.state, State::Advised);
    assert_eq!(i.severity, Severity::Warning);
    assert_eq!(i.confidence, Some(ConfidenceClass::Medium), "caveated fact");
    assert!(i.summary.contains("HPSBGN04141"), "{}", i.summary);
}

/// 724 (BC-3997): the minimum was of 2022, so a version that HP's bulletins of September 2026 name as open to attack
/// was ok.
#[test]
fn an_hpsa_below_the_newest_bulletin_is_advised_to_update() {
    for version in ["9.42.7.0", "9.53.2.0", "9.55.9.99"] {
        let i = d10_of(&hp("HP Pavilion Laptop 15-eg0xxx", version));
        assert_eq!(i.state, State::Advised, "{version}");
        assert!(
            i.summary.contains("is older than 9.55.10.0"),
            "{}",
            i.summary
        );
    }
}

#[test]
fn hp_with_a_current_hpsa_is_ok() {
    let i = d10_of(&hp("HP Pavilion Laptop 15-eg0xxx", "9.55.10.0"));
    assert_eq!(i.state, State::Ok);
    assert_eq!(i.confidence, Some(ConfidenceClass::Medium));
}

// --- Lenovo -----------------------------------------------------------------------------------------------

fn lenovo(product: &str, su: &str, vantage: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "LENOVO"),
        ("system.product", product),
        ("oemtool.lenovo.su", su),
        ("oemtool.lenovo.vantage", vantage),
    ])
}

#[test]
fn a_thinkpad_without_tools_is_advised_commercial_vantage_or_system_update() {
    let i = d10_of(&lenovo("21AHCTO1WW", "absent", "absent"));
    assert_eq!(i.state, State::Advised);
    assert_eq!(
        i.actions,
        [
            "Install Lenovo Commercial Vantage or Lenovo System Update from Lenovo's support site to receive \
          BIOS and driver updates."
        ]
    );
}

#[test]
fn a_consumer_lenovo_without_tools_is_advised_lenovo_vantage() {
    let i = d10_of(&lenovo("82XVCTO1WW", "absent", "absent"));
    assert_eq!(
        i.actions,
        ["Install Lenovo Vantage from Lenovo's support site to receive BIOS and driver updates."]
    );
}

#[test]
fn either_lenovo_tool_is_enough_and_has_no_minimum_version() {
    for (su, vantage, names) in [
        ("5.08.03.59", "absent", "Lenovo System Update is installed."),
        ("absent", "4.1.30.0", "Lenovo Vantage is installed."),
        (
            "5.08.03.59",
            "4.1.30.0",
            "Lenovo System Update and Lenovo Vantage are installed.",
        ),
    ] {
        let i = d10_of(&lenovo("21AHCTO1WW", su, vantage));
        assert_eq!(i.state, State::Ok, "{su} {vantage}");
        assert_eq!(i.summary, names);
        assert!(
            i.notes
                .iter()
                .all(|n| n.starts_with("No minimum version for")),
            "{:?}",
            i.notes
        );
    }
}

#[test]
fn a_lenovo_service_error_does_not_hide_an_installed_system_update() {
    let s = snap(&[
        ("system.manufacturer", "LENOVO"),
        ("system.product", "21AHCTO1WW"),
        ("oemtool.lenovo.su", "5.08.03.59"),
        ("oemtool.service_error", "access denied"),
    ]);
    let i = d10_of(&s);
    assert_eq!(i.state, State::Ok);
    assert_eq!(i.missing, ["inventory oemtool.lenovo.vantage"]);
}

#[test]
fn the_builtin_minimums_name_their_advisory_and_lenovo_has_none() {
    let facts = PlatformFacts::builtin();
    let tools: Vec<Tool> = facts.tools.iter().map(|f| f.value.tool).collect();
    assert_eq!(tools, [Tool::DellCommandUpdate, Tool::HpSupportAssistant]);
    let known: Vec<(String, &str, String)> = facts
        .tools
        .iter()
        .map(|f| {
            (
                version_text(&f.value.version),
                f.value.advisory.as_str(),
                f.as_of.to_string(),
            )
        })
        .collect();
    assert_eq!(
        known,
        [
            ("5.7.1".to_owned(), "DSA-2026-309", "2026-10-06".to_owned()),
            (
                "9.55.10.0".to_owned(),
                "HPSBGN04141 (CVE-2026-19915)",
                "2027-01-01".to_owned()
            ),
        ]
    );
}
