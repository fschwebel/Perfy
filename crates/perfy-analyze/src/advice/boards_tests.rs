// Test fixtures use small constants and windows within the committed text.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::check;

fn table() -> Table {
    parse(BOARDS_TSV).expect("the committed boards.tsv parses")
}

const HEAD: &str = "# as_of\tMSI\t2026-10-06\tofficial MSI source\n\
                    # as_of\tASUS\t2026-10-06\tofficial ASUS source\n\
                    vendor\tproduct\tchipset\tsocket\tmemory\tslots\tmax_gib\tbios_version\tbios_date\t\
                    product_verified\n";

fn small(rows: &str) -> Vec<Fact<BiosRelease>> {
    facts(&parse(&format!("{HEAD}{rows}")).expect("parses")).0
}

fn id<'a>(
    manufacturer: Option<&'a str>,
    product: &'a str,
    version: Option<&'a str>,
) -> BoardId<'a> {
    BoardId {
        manufacturer,
        product,
        bios_version: version,
    }
}

const MSI_MFR: Option<&str> = Some("Micro-Star International Co., Ltd.");

#[test]
fn the_committed_file_parses_whole_with_every_vendor_dated() {
    let t = table();
    let rows = BOARDS_TSV
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("vendor\t") && !l.is_empty())
        .count();
    assert_eq!(t.boards.len(), rows);
    assert!(t.boards.len() > 500, "{} boards", t.boards.len());
    assert!(t.vendors.iter().any(|(v, _, _)| *v == Vendor::Asus));
    assert!(t.vendors.iter().any(|(v, _, _)| *v == Vendor::Msi));
}

#[test]
fn the_users_board_matches_its_bios_and_capacity_facts() {
    let (bios, memory) = facts(&table());
    let board = id(MSI_MFR, "MPG X870E CARBON WIFI (MS-7E49)", Some("1.A50"));
    let (f, via) = find_bios(&bios, &board).expect("a BIOS fact");
    assert_eq!(via, Via::Product);
    assert_eq!(f.value.board, "MPG X870E CARBON WIFI (MS-7E49)");
    assert_eq!(msi_line(&f.value.version), Some(b'1'));
    assert!(f.source.starts_with("official MSI"), "{}", f.source);
    let m = find_memory(&memory, &board).expect("a capacity fact");
    assert_eq!((m.value.slots, m.value.max_gib), (Some(4), Some(256)));
    assert_eq!(m.expires(), m.as_of.add_days(CAPACITY_DAYS));
    assert_eq!(f.expires(), f.as_of.add_days(CURRENT_DAYS));
}

#[test]
fn an_unknown_board_has_no_fact() {
    let (bios, memory) = facts(&table());
    let board = id(
        Some("ASUSTeK COMPUTER INC."),
        "PRIME X999-NOT A BOARD",
        Some("0401"),
    );
    assert!(find_bios(&bios, &board).is_none());
    assert!(find_memory(&memory, &board).is_none());
}

#[test]
fn a_manufacturer_outside_the_facts_file_has_no_board_facts_even_for_a_known_product() {
    let (bios, _) = facts(&table());
    let board = id(
        Some("Dell Inc."),
        "MPG X870E CARBON WIFI (MS-7E49)",
        Some("1.A50"),
    );
    assert!(find_bios(&bios, &board).is_none());
}

#[test]
fn products_match_without_case_or_spaces_but_never_as_a_substring() {
    let bios = small(
        "ASUS\tPRIME B650-PLUS\tB650\tAM5\tDDR5\t4\t192\t3201\t2026-08-01\tyes\n\
         ASUS\tPRIME B650-PLUS WIFI\tB650\tAM5\tDDR5\t4\t192\t3202\t2026-08-02\tyes\n",
    );
    let asus = Some("ASUSTeK COMPUTER INC.");
    let got = |p: &str| {
        find_bios(&bios, &id(asus, p, Some("3000"))).map(|(f, _)| f.value.version.clone())
    };
    assert_eq!(got("prime  b650-plus"), Some("3201".to_owned()));
    assert_eq!(got("PRIME B650-PLUS WIFI"), Some("3202".to_owned()));
    assert_eq!(got("PRIME B650"), None);
    assert_eq!(got("PRIME B650-PLUS WIFI II"), None);
}

#[test]
fn msi_bios_facts_follow_the_ms_code_and_the_installed_bios_line() {
    let bios = small(
        "MSI\tMEG X670 ACE (MS-7D69)\tX670\tAM5\tDDR5\t4\t256\t1.O0\t2026-06-03\tyes\n\
         MSI\tPRO B660M-A CEC WIFI DDR4 (MS-7D37)\tB660\tLGA1700\tDDR4\t-\t-\t-\t-\tyes\n\
         MSI\tPRO B660M-VC WIFI DDR4 (MS-7D37)\tB660\tLGA1700\tDDR4\t-\t-\t1.O0\t2026-08-20\tyes\n\
         MSI\tPRO B760M-VC WIFI DDR4 (MS-7D37)\tB760\tLGA1700\tDDR4\t-\t-\t3.10\t2026-08-25\tyes\n",
    );
    let found = |p: &str, v: Option<&str>| {
        find_bios(&bios, &id(MSI_MFR, p, v)).map(|(f, via)| (f.value.version.clone(), via))
    };
    assert_eq!(
        found("MEG X670E ACE (MS-7D69)", Some("1.N0")),
        Some(("1.O0".to_owned(), Via::MsCodeAndLine { line: b'1' })),
        "a release-note typo in the product"
    );
    assert_eq!(
        found("PRO B660M-A CEC WIFI DDR4 (MS-7D37)", Some("1.K0")),
        Some(("1.O0".to_owned(), Via::MsCodeAndLine { line: b'1' })),
        "a board without a single release finds its line's"
    );
    assert_eq!(
        found("PRO B660M-A CEC WIFI DDR4 (MS-7D37)", Some("2.C0")),
        None,
        "no fact for line 2"
    );
    assert_eq!(
        found("PRO B760M-VC WIFI DDR4 (MS-7D37)", Some("3.00")),
        Some(("3.10".to_owned(), Via::Product))
    );
    assert_eq!(
        found("PRO B760M-VC WIFI DDR4 (MS-7D37)", None),
        Some(("3.10".to_owned(), Via::Product)),
        "without a readable line, the product alone"
    );
    assert_eq!(
        find_bios(&bios, &id(None, "MEG X670E ACE (MS-7D69)", Some("1.N0")))
            .map(|(f, _)| f.value.version.clone()),
        Some("1.O0".to_owned()),
        "an absent manufacturer: the MS code marks an MSI board"
    );
}

#[test]
fn vendors_are_read_from_their_smbios_manufacturer() {
    let got: Vec<Option<Vendor>> = [
        "ASUSTeK COMPUTER INC.",
        "Micro-Star International Co., Ltd.",
        "Gigabyte Technology Co., Ltd.",
        "ASRock",
        "COLORFUL",
        "EVGA",
        "MAXSUN",
        "NZXT",
        "Supermicro",
        "Super Micro Computer, Inc.",
        "Dell Inc.",
        "",
    ]
    .iter()
    .map(|m| Vendor::of_manufacturer(m))
    .collect();
    assert_eq!(
        got,
        [
            Some(Vendor::Asus),
            Some(Vendor::Msi),
            Some(Vendor::Gigabyte),
            Some(Vendor::Asrock),
            Some(Vendor::Colorful),
            Some(Vendor::Evga),
            Some(Vendor::Maxsun),
            Some(Vendor::Nzxt),
            Some(Vendor::Supermicro),
            Some(Vendor::Supermicro),
            None,
            None
        ]
    );
    assert_eq!(
        ms_code("MPG X870E CARBON WIFI(ms-7e51)"),
        Some("7E49".to_owned())
    );
    assert_eq!(ms_code("MPG X870E CARBON WIFI (MS-7E5)"), None);
    assert_eq!(
        (
            msi_line("1.A50"),
            msi_line("A.20"),
            msi_line("1."),
            msi_line("3401")
        ),
        (Some(b'1'), None, None, None)
    );
}

#[test]
fn malformed_files_are_errors() {
    let cases = [
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t4\t256\t1.A90\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t4\t256\t1.A90\t2026-13-01\tyes\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t4\t256\t-\t2026-01-01\tyes\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR6\t4\t256\t-\t-\tyes\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t9\t256\t-\t-\tyes\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t4\t256\t-\t-\tyes\textra\n"),
        format!("{HEAD}Gigabyte\tX\tX870\tAM5\tDDR5\t4\t256\t-\t-\tyes\n"),
        format!("{HEAD}MSI\t\tX870\tAM5\tDDR5\t4\t256\t-\t-\tyes\n"),
        format!("{HEAD}MSI\tX\u{e9}\tX870\tAM5\tDDR5\t4\t256\t-\t-\tyes\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t4\t256\t-\t-\n"),
        format!("{HEAD}MSI\tX\tX870\tAM5\tDDR5\t4\t256\t-\t-\tmaybe\n"),
        format!("# as_of\tMSI\t2026-10-06\ta\n{HEAD}"),
        "x".repeat(MAX_TEXT + 1),
    ];
    let errors = cases.iter().filter(|c| parse(c).is_err()).count();
    assert_eq!(errors, cases.len());
}

#[test]
fn mutated_files_never_panic_and_stay_bounded() {
    let base = BOARDS_TSV.as_bytes();
    check("boards-parse-mutations", 400, |rng, _| {
        // A window of the committed file, then random byte edits.
        let start = usize::try_from(rng.below(base.len() as u64)).unwrap_or(0);
        let len = usize::try_from(rng.below(4096)).unwrap_or(0);
        let mut bytes = base[start..base.len().min(start + len)].to_vec();
        if rng.chance(0.5) {
            bytes.splice(0..0, HEAD.bytes());
        }
        for _ in 0..rng.below(8) {
            let at = usize::try_from(rng.below(bytes.len() as u64 + 1)).unwrap_or(0);
            match rng.below(4) {
                0 => bytes.insert(at, u8::try_from(rng.below(256)).unwrap_or(0)),
                1 if at < bytes.len() => {
                    bytes.remove(at);
                }
                2 => bytes.insert(at, b'\t'),
                _ => bytes.insert(at, b'\n'),
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        match parse(&text) {
            Ok(t) if t.boards.len() > MAX_LINES => Err(format!("{} boards", t.boards.len())),
            Ok(t) => {
                let (b, m) = facts(&t);
                (b.len() <= t.boards.len() && m.len() <= t.boards.len())
                    .then_some(())
                    .ok_or_else(|| "more facts than boards".to_owned())
            }
            Err(_) => Ok(()),
        }
    });
}

/// A table with one row per added vendor, in each vendor's product convention.
const VENDORS_TSV: &str = "# as_of\tColorful\t2026-10-06\tofficial Colorful source\n\
     # as_of\tEVGA\t2026-10-06\tofficial EVGA source\n\
     # as_of\tMaxsun\t2026-10-06\tofficial Maxsun source\n\
     # as_of\tNZXT\t2026-10-06\tofficial NZXT source\n\
     # as_of\tSupermicro\t2026-10-06\tofficial Supermicro source\n\
     vendor\tproduct\tchipset\tsocket\tmemory\tslots\tmax_gib\tbios_version\tbios_date\tproduct_verified\n\
     Colorful\tCVN B760M FROZEN WIFI V20\tB760\tLGA1700\tDDR5\t2\t96\t1020\t2026-08-01\tno\n\
     EVGA\tZ690 DARK KINGPIN\tZ690\tLGA1700\tDDR5\t2\t64\t2.13\t2023-03-31\tyes\n\
     Maxsun\tMS-Challenger B650M\tB650\tAM5\tDDR5\t2\t96\tB1.7G\t2026-06-04\tyes\n\
     Maxsun\tMS-iCraft B850 AIGA\tB850\tAM5\tDDR5\t4\t256\tE2.3D\t2026-07-23\tno\n\
     NZXT\tN7 B550\tB550\tAM4\tDDR4\t4\t128\t3.90\t2025-09-09\tno\n\
     Supermicro\tX13SAE-F\tW680\tLGA1700\tDDR5\t4\t192\t5.3\t2026-06-04\tno\n";

fn vendor_facts() -> (Vec<Fact<BiosRelease>>, Vec<Fact<BoardMemory>>) {
    facts(&parse(VENDORS_TSV).expect("parses"))
}

/// The BIOS version, caveat and slot count found for a board.
fn found(manufacturer: &str, product: &str) -> Option<(String, Option<String>, Option<u32>)> {
    let (bios, memory) = vendor_facts();
    let board = id(Some(manufacturer), product, None);
    let (f, via) = find_bios(&bios, &board)?;
    assert_eq!(via, Via::Product);
    let slots = find_memory(&memory, &board).and_then(|m| m.value.slots);
    Some((f.value.version.clone(), f.caveat.clone(), slots))
}

fn unverified() -> Option<String> {
    Some(UNVERIFIED.to_owned())
}

#[test]
fn colorful_boards_match_their_unverified_model_name_with_the_revision_only_when_equal() {
    assert_eq!(
        found("COLORFUL", "CVN B760M FROZEN WIFI V20"),
        Some(("1020".to_owned(), unverified(), Some(2)))
    );
    assert_eq!(found("COLORFUL", "CVN B760M FROZEN WIFI"), None);
    assert_eq!(
        found(
            "Micro-Star International Co., Ltd.",
            "CVN B760M FROZEN WIFI V20"
        ),
        None
    );
}

#[test]
fn evga_boards_match_the_product_evgas_bios_update_checks() {
    assert_eq!(
        found("EVGA", "Z690 DARK KINGPIN"),
        Some(("2.13".to_owned(), None, Some(2)))
    );
    assert_eq!(found("EVGA", "Z690 DARK K|NGP|N"), None);
}

#[test]
fn maxsun_boards_match_verified_and_convention_products_the_latter_with_a_caveat() {
    assert_eq!(
        found("MAXSUN", "MS-Challenger B650M"),
        Some(("B1.7G".to_owned(), None, Some(2)))
    );
    assert_eq!(
        found("MAXSUN", "ms-icraft b850 aiga"),
        Some(("E2.3D".to_owned(), unverified(), Some(4)))
    );
    assert_eq!(found("MAXSUN", "MS-Challenger B650M (Model Ver:V3)"), None);
}

#[test]
fn nzxt_boards_match_their_unverified_model_name_and_the_firmware_p_prefix_is_ignored() {
    assert_eq!(
        found("NZXT", "N7 B550"),
        Some(("3.90".to_owned(), unverified(), Some(4)))
    );
    assert_eq!(found("ASRock", "N7 B550"), None, "another manufacturer");
    assert!(Vendor::Nzxt.is_listed_release("P3.90", "3.90"));
    assert!(Vendor::Nzxt.is_listed_release(" 3.90 ", "3.90"));
    assert!(!Vendor::Nzxt.is_listed_release("P3.80", "3.90"));
    assert!(!Vendor::Nzxt.is_listed_release("", ""));
    assert!(
        !Vendor::Asrock.is_listed_release("P3.90", "3.90"),
        "only NZXT"
    );
    assert!(Vendor::Asus.is_listed_release("1681", "1681"));
}

#[test]
fn supermicro_boards_match_their_unverified_board_model() {
    assert_eq!(
        found("Supermicro", "X13SAE-F"),
        Some(("5.3".to_owned(), unverified(), Some(4)))
    );
    assert_eq!(found("Supermicro", "X13SAE"), None);
}

#[test]
fn the_committed_file_has_rows_for_every_fetched_vendor_and_marks_unverified_products() {
    let t = table();
    for v in [
        Vendor::Asus,
        Vendor::Msi,
        Vendor::Colorful,
        Vendor::Evga,
        Vendor::Maxsun,
        Vendor::Nzxt,
        Vendor::Supermicro,
    ] {
        assert!(
            t.boards.iter().any(|b| b.vendor == v),
            "{} has rows",
            v.name()
        );
    }
    for v in [Vendor::Colorful, Vendor::Nzxt, Vendor::Supermicro] {
        assert!(
            t.boards
                .iter()
                .filter(|b| b.vendor == v)
                .all(|b| !b.product_verified),
            "{} products are unverified",
            v.name()
        );
    }
    assert!(
        t.boards
            .iter()
            .filter(|b| matches!(b.vendor, Vendor::Asus | Vendor::Msi))
            .all(|b| b.product_verified)
    );
}
