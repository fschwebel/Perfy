//! D1 on Dell, HP and Lenovo systems: the OEM system BIOS facts (DEC-113) matched by system manufacturer and
//! key, under the lower-bound rule. The facts are an inline `oem.tsv` as of 2026-10-06, so the tests do not
//! depend on a refresh of the committed file.

use super::*;
use crate::advice::oem;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-06T12:00:00Z, the as-of date of the facts below.
const NOW: i64 = 1_791_288_000;

const OEM: &str = "# as_of\tDell\t2026-10-06\tDell catalog\n\
                   # as_of\tHP\t2026-10-06\tHP catalog\n\
                   # as_of\tLenovo\t2026-10-06\tLenovo catalog\n\
                   vendor\tkey\tmodel\tbios_version\tbios_date\tsource\n\
                   Dell\t0A1F\tLatitude 7420\t1.20.0\t2026-05-14\tdownloads.dell.com\n\
                   HP\t8870\tHP ZBook Fury 15 G8 Mobile Workstation PC\t01.25.00\t2026-06-12\tftp.hp.com\n\
                   Lenovo\t21AH\tThinkPad T14 Gen 3\t1.48_1.28\t2026-07-01\tdownload.lenovo.com\n\
                   Lenovo\t13E1\tThinkCentre M75Q Gen 2 / ThinkCentre M75Q Gen 5\t-\t-\t-\n\
                   Lenovo\t20M8\tThinkPad L380 Yoga\t1.40\t2025-08-11\tdownload.lenovo.com\n";

fn day(days_after_as_of: i64) -> Date {
    Date::new(2026, 10, 6)
        .expect("valid")
        .add_days(days_after_as_of)
}

fn facts() -> PlatformFacts {
    PlatformFacts {
        oem: oem::parse(OEM).expect("parses"),
        ..PlatformFacts::builtin()
    }
}

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

/// A Dell Latitude 7420 (SKU 0A1F) with a BIOS of `date`.
fn dell(date: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.product", "Latitude 7420"),
        ("system.sku", "0A1F"),
        ("board.product", "07MHG4"),
        ("bios.version", "1.19.0"),
        ("bios.date", date),
        ("cpu.microcode", "0x000000B4"),
    ])
}

/// An HP ZBook Fury 15 G8 (platform 8870) with BIOS `version` of `date`.
fn hp(version: &str, date: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "HP"),
        (
            "system.product",
            "HP ZBook Fury 15 G8 Mobile Workstation PC",
        ),
        ("board.product", "8870"),
        ("bios.version", version),
        ("bios.date", date),
        ("cpu.microcode", "0x000000B4"),
    ])
}

/// A ThinkPad T14 Gen 3 (machine type 21AH) with BIOS `version` of `date`.
fn lenovo(product: &str, version: &str, date: &str) -> Snapshot {
    snap(&[
        ("system.manufacturer", "LENOVO"),
        ("system.product", product),
        ("board.product", product),
        ("bios.version", version),
        ("bios.date", date),
        ("cpu.microcode", "0x000000B4"),
    ])
}

fn has_evidence(item: &Item, text: &str) -> bool {
    item.evidence.iter().any(|e| e.value.contains(text))
}

#[test]
fn a_dell_system_is_matched_by_its_sku_and_an_older_bios_is_outdated() {
    let s = dell("2025-12-01");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(item.state, State::Advised);
}

#[test]
fn the_dell_advice_names_the_system_and_the_vendor_tool() {
    let s = dell("2025-12-01");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(
        (
            has_evidence(&item, "Dell 0A1F: Latitude 7420, as of 2026-10-06"),
            item.actions.first().map(String::as_str)
        ),
        (
            true,
            Some(
                "Confirm the newest BIOS for this system with Dell SupportAssist (consumer models) or Dell \
                 Command | Update (business models), or on Dell's support page (Perfy has no network access; the \
                 facts file can be outdated)."
            )
        )
    );
}

#[test]
fn an_hp_system_is_matched_by_its_platform_id_and_a_current_bios_is_ok() {
    let s = hp("T95 Ver. 01.25.00", "2026-06-12");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(
        (item.state, item.summary.as_str()),
        (
            State::Ok,
            "The BIOS is not older than 01.25.00 dated 2026-06-12, the newest release for this system in the facts \
             file (recorded on 2026-10-06, 1 day ago)."
        )
    );
}

#[test]
fn the_listed_release_is_never_outdated_when_its_rom_date_precedes_the_catalog_date() {
    let s = hp("T95 Ver. 01.25.00", "2026-06-10");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(item.state, State::Ok);
}

#[test]
fn a_lenovo_system_is_matched_by_its_machine_type_and_an_older_bios_is_outdated_whatever_the_fact_age()
 {
    let s = lenovo("21AHCTO1WW", "N3BET45W (1.45 )", "2026-03-02");
    let item = d1(Inv(Some(&s)), &facts(), day(400));
    assert_eq!(item.state, State::Advised);
}

#[test]
fn an_old_lenovo_fact_states_the_release_as_a_lower_bound() {
    let s = lenovo("21AHCTO1WW", "N3BET45W (1.45 )", "2026-03-02");
    let item = d1(Inv(Some(&s)), &facts(), day(400));
    assert!(has_evidence(
        &item,
        "at least 1.48_1.28 dated 2026-07-01 existed on 2026-10-06; a newer one may exist (Lenovo update \
         catalog (download.lenovo.com))"
    ));
}

#[test]
fn a_current_lenovo_bios_cannot_be_confirmed_from_a_fact_older_than_120_days() {
    let s = lenovo("21AHCTO1WW", "N3BET48W (1.48 )", "2026-07-01");
    let item = d1(Inv(Some(&s)), &facts(), day(121));
    assert_eq!(
        (item.state, item.actions.clone()),
        (
            State::InsufficientEvidence,
            vec![
                "Check for a newer BIOS with Lenovo Vantage or Lenovo System Update, or on Lenovo's support \
                 page (Perfy has no network access)."
                    .to_owned()
            ]
        )
    );
}

#[test]
fn a_lenovo_machine_type_without_a_single_bios_release_makes_no_bios_claim() {
    let s = lenovo("13E1000AUS", "M3CKT40A", "2026-01-01");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(
        (
            item.state,
            item.missing.iter().any(|m| m.starts_with(
                "a single newest BIOS for this system (the Lenovo catalog lists none for 13E1)"
            ))
        ),
        (State::InsufficientEvidence, true)
    );
}

// A ThinkPad L380 Yoga (machine type 20M8, released 2018: in the facts since item 224 widened the Lenovo scope to
// 2017). Its SMBIOS BIOS version reads `R0RET57W (1.40 )`; the catalog lists `1.40` with the package date, after
// the ROM date. The ROM dates below are illustrative.

#[test]
fn an_l380_yoga_with_bios_1_35_is_outdated_against_the_listed_1_40() {
    let s = lenovo("20M8CTO1WW", "R0RET52W (1.35 )", "2024-03-12");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(item.state, State::Advised);
}

#[test]
fn an_l380_yoga_with_the_listed_bios_1_40_is_current_despite_an_earlier_rom_date() {
    let s = lenovo("20M8CTO1WW", "R0RET57W (1.40 )", "2025-07-28");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(item.state, State::Ok);
}

#[test]
fn the_committed_facts_call_an_l380_yoga_with_bios_1_35_outdated() {
    let s = lenovo("20M8CTO1WW", "R0RET52W (1.35 )", "2024-03-12");
    let item = d1(Inv(Some(&s)), &PlatformFacts::builtin(), day(40));
    assert_eq!(item.state, State::Advised);
}

#[test]
fn an_unknown_oem_system_has_insufficient_evidence_and_names_its_key() {
    let s = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0FFF"),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("bios.version", "1.0.0"),
        ("bios.date", "2020-01-01"),
        ("cpu.microcode", "0x000000B4"),
    ]);
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(
        (item.state, item.missing.first().map(String::as_str)),
        (
            State::InsufficientEvidence,
            Some("fact newest BIOS for this Dell system (its system.sku is not in the facts file)")
        ),
        "a Dell system is never matched by a retail board's facts"
    );
}

#[test]
fn a_dell_system_missing_from_the_facts_file_is_sent_to_the_dell_tools() {
    // Item 425: the vendor comes from the system manufacturer, so a microcode below Intel's fix on an unlisted Dell
    // system names Dell's tools, as for a listed one, not "the board vendor's support page".
    let s = snap(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0FFF"),
        ("bios.version", "1.0.0"),
        ("bios.date", "2020-01-01"),
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.model", "0xB7"),
        ("cpu.microcode", "0x0000012B"),
    ]);
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    assert_eq!(
        (item.state, item.actions.first().map(String::as_str)),
        (
            State::Advised,
            Some(
                "Confirm the newest BIOS for this system with Dell SupportAssist (consumer models) or Dell \
                 Command | Update (business models), or on Dell's support page (Perfy has no network access; the \
                 facts file can be outdated)."
            )
        )
    );
}

#[test]
fn the_oem_keys_are_recorded_as_evidence() {
    let s = dell("2025-12-01");
    let item = d1(Inv(Some(&s)), &facts(), day(1));
    let keys: Vec<&str> = item.inventory_keys().collect();
    assert!(keys.contains(&"system.manufacturer") && keys.contains(&"system.sku"));
}

// --- item 441: a retail board names its maker's support page ------------------------------------------------

/// The pairs of a retail desktop board of `manufacturer` that no facts file lists, on an Intel 13th generation
/// processor whose microcode is below Intel's fix: D1 is advised, with its first step confirming the newest BIOS.
fn retail_board_pairs(manufacturer: Option<&str>) -> Vec<(&str, &str)> {
    let mut pairs = vec![
        ("board.product", "X999-NOT A BOARD"),
        ("bios.version", "1.0.0"),
        ("bios.date", "2020-01-01"),
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.model", "0xB7"),
        ("cpu.microcode", "0x0000012B"),
    ];
    if let Some(m) = manufacturer {
        pairs.push(("board.manufacturer", m));
    }
    pairs
}

fn first_step(pairs: &[(&str, &str)]) -> (State, Option<String>) {
    let item = d1(Inv(Some(&snap(pairs))), &facts(), day(1));
    (item.state, item.actions.first().cloned())
}

fn confirm_text(who: &str) -> String {
    format!(
        "Confirm the newest BIOS for this board on {who} (Perfy has no network access; the facts file can be \
         outdated)."
    )
}

#[test]
fn a_retail_board_names_its_makers_support_page() {
    let makers = [
        ("ASUSTeK COMPUTER INC.", "ASUS's support page"),
        ("ASUS", "ASUS's support page"),
        ("Micro-Star International Co., Ltd.", "MSI's support page"),
        ("MSI", "MSI's support page"),
        ("Gigabyte Technology Co., Ltd.", "Gigabyte's support page"),
        ("ASRock", "ASRock's support page"),
        (
            "COLORFUL TECHNOLOGY AND DEVELOPMENT CO.,LTD",
            "Colorful's support page",
        ),
        ("EVGA", "EVGA's support page"),
        ("MAXSUN", "Maxsun's support page"),
        ("NZXT", "NZXT's support page"),
        ("Supermicro", "Supermicro's support page"),
    ];
    for (manufacturer, page) in makers {
        assert_eq!(
            first_step(&retail_board_pairs(Some(manufacturer))),
            (State::Advised, Some(confirm_text(page))),
            "{manufacturer}"
        );
    }
}

#[test]
fn an_unknown_empty_or_hostile_board_maker_keeps_the_generic_support_page() {
    let hostile = "ASU<script>alert(1)</script> \u{202e}".repeat(20);
    let generic = (
        State::Advised,
        Some(confirm_text("the board vendor's support page")),
    );
    for manufacturer in [
        "Biostar Microtech",
        "To be filled by O.E.M.",
        "Default string",
        "   ",
        "ASU",
        "The ASUS Store",
        &hostile,
    ] {
        assert_eq!(
            first_step(&retail_board_pairs(Some(manufacturer))),
            generic,
            "{manufacturer:?}"
        );
    }
    assert_eq!(first_step(&retail_board_pairs(None)), generic);
}

#[test]
fn a_retail_board_whose_bios_cannot_be_confirmed_current_names_its_makers_page() {
    // The facts list this MSI board's newest BIOS, but that fact is older than the day the advice is given.
    let pairs = |maker| {
        snap(&[
            ("board.manufacturer", maker),
            ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
            ("bios.version", "1.A80"),
            ("bios.date", "2026-01-08"),
        ])
    };
    let item = d1(
        Inv(Some(&pairs("Micro-Star International Co., Ltd."))),
        &PlatformFacts::builtin(),
        day(1000),
    );
    assert_eq!(
        item.actions,
        ["Check MSI's support page for a newer BIOS (Perfy has no network access)."]
    );
}

#[test]
fn a_dell_system_keeps_its_vendor_tools_whatever_the_board_maker_says() {
    let step = first_step(&[
        ("system.manufacturer", "Dell Inc."),
        ("system.sku", "0FFF"),
        ("board.manufacturer", "ASUSTeK COMPUTER INC."),
        ("bios.version", "1.0.0"),
        ("bios.date", "2020-01-01"),
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.model", "0xB7"),
        ("cpu.microcode", "0x0000012B"),
    ])
    .1
    .expect("a step");
    assert!(
        step.starts_with("Confirm the newest BIOS for this system with Dell SupportAssist")
            && step.contains("or on Dell's support page"),
        "{step}"
    );
}
