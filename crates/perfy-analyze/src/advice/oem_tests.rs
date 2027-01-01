use super::*;

#[test]
fn manufacturers_name_their_vendor() {
    let got: Vec<Option<Vendor>> = [
        "Dell Inc.",
        "HP",
        "Hewlett-Packard",
        "LENOVO",
        "Micro-Star International Co., Ltd.",
        "HPE",
    ]
    .iter()
    .map(|m| Vendor::of_manufacturer(m))
    .collect();
    assert_eq!(
        got,
        [
            Some(Vendor::Dell),
            Some(Vendor::Hp),
            Some(Vendor::Hp),
            Some(Vendor::Lenovo),
            None,
            None
        ]
    );
}

#[test]
fn keys_are_read_in_each_vendors_form() {
    assert_eq!(
        (
            Vendor::Dell.key_of(" 0a1f "),
            Vendor::Hp.key_of("8870"),
            Vendor::Lenovo.key_of("21AHCTO1WW"),
            Vendor::Hp.key_of("Default string"),
            Vendor::Lenovo.key_of("21A"),
        ),
        (
            Some("0A1F".to_owned()),
            Some("8870".to_owned()),
            Some("21AH".to_owned()),
            None,
            None
        )
    );
}

fn system(version: &str) -> OemSystem {
    OemSystem {
        vendor: Vendor::Lenovo,
        key: "21AH".to_owned(),
        model: "ThinkPad T14 Gen 3".to_owned(),
        bios: Some(OemBios {
            version: version.to_owned(),
            date: Date::new(2026, 7, 1).expect("valid"),
        }),
        domain: "download.lenovo.com".to_owned(),
    }
}

#[test]
fn the_listed_release_is_recognised_in_the_smbios_version_as_a_whole_word() {
    let cases = [
        ("1.48_1.28", "N3BET48W (1.48 )", true),
        ("1.48_1.28", "N3BET28W (1.28 )", false),
        ("1.4", "N3BET41W (1.41 )", false),
        ("BIOS1.64_EC1.35", "R2EET64W (1.64 )", true),
        ("M2WKT65A_1.101", "M2WKT65A", true),
        ("M2WKT65A_1.101", "M2WKT64A", false),
    ];
    let got: Vec<bool> = cases
        .iter()
        .map(|(listed, installed, _)| system(listed).is_installed(installed))
        .collect();
    let want: Vec<bool> = cases.iter().map(|c| c.2).collect();
    assert_eq!(got, want);
}

#[test]
fn hp_reports_the_version_after_the_family_code() {
    let mut s = system("01.25.00");
    s.vendor = Vendor::Hp;
    assert!(s.is_installed("T95 Ver. 01.25.00") && !s.is_installed("T95 Ver. 01.25.01"));
}

#[test]
fn the_committed_file_parses_whole() {
    let facts = parse(OEM_TSV).expect("the committed oem.tsv parses");
    let rows = OEM_TSV
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("vendor\t") && !l.is_empty())
        .count();
    assert_eq!(facts.len(), rows);
}

/// 724 (BC-3995): a catalog that states its own date keeps the day it was read beside it; the others have none.
#[test]
fn a_read_on_line_gives_the_facts_of_its_vendor_the_day_of_the_reading() {
    let row = |v: &str| format!("{v}\t8870\tModel\t01.25.00\t2026-05-12\tftp.hp.com\n");
    let head = "# as_of\tDell\t2026-06-12\tcatalog\n# read_on\tDell\t2027-01-01\n# as_of\tHP\t2027-01-01\tcatalog\n";
    let facts = parse(&format!("{head}{}{}", row("Dell"), row("HP"))).expect("parses");
    let found: Vec<(Vendor, String, Option<String>, bool)> = facts
        .iter()
        .map(|f| {
            (
                f.value.vendor,
                f.as_of.to_string(),
                f.read_on.map(|d| d.to_string()),
                f.is_lower_bound_only(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                Vendor::Dell,
                "2026-06-12".to_owned(),
                Some("2027-01-01".to_owned()),
                true
            ),
            (Vendor::Hp, "2027-01-01".to_owned(), None, false),
        ]
    );
    assert!(parse("# read_on\tDell\tlater\n").is_err());
}

#[test]
fn the_committed_file_has_an_hp_and_a_lenovo_system() {
    let facts = parse(OEM_TSV).expect("parses");
    let has = |v: Vendor, k: &str| {
        facts
            .iter()
            .any(|f| f.value.vendor == v && f.value.key == k)
    };
    assert!(has(Vendor::Hp, "8870") && has(Vendor::Lenovo, "21AH"));
}

#[test]
fn the_committed_lenovo_facts_reach_back_to_2017_models() {
    // Item 224: ThinkPad T470 (20HD, 2017), T480 (20L5, 2018), X1 Carbon 6th Gen (20KH, 2018) and L380 Yoga
    // (20M8, 2018) are in scope; the 2016 ThinkPad T460 (20FN) and T460s (20F9) are not.
    let facts = parse(OEM_TSV).expect("parses");
    let has = |k: &str| {
        facts
            .iter()
            .any(|f| f.value.vendor == Vendor::Lenovo && f.value.key == k && f.value.bios.is_some())
    };
    let keys = ["20HD", "20L5", "20KH", "20M8", "20FN", "20F9"];
    assert_eq!(
        keys.map(has),
        [true, true, true, true, false, false],
        "presence of {keys:?}"
    );
}

#[test]
fn builtin_facts_carry_the_committed_oem_systems() {
    let n = parse(OEM_TSV).expect("parses").len();
    assert_eq!(super::super::PlatformFacts::builtin().oem.len(), n);
}

#[test]
fn malformed_lines_are_errors() {
    let head = "# as_of\tHP\t2026-10-06\tHP catalog\n";
    for bad in [
        "HP\t88G0\tModel\t01.00.00\t2026-01-01\tftp.hp.com",
        "HP\t8870\tModel\t01.00.00\t2026-13-01\tftp.hp.com",
        "Lenovo\t21AH\tModel\t1.48\t2026-07-01\tdownload.lenovo.com",
        "HP\t8870\tModel",
    ] {
        assert!(parse(&format!("{head}{bad}\n")).is_err(), "{bad:?}");
    }
}

#[test]
fn an_unknown_vendor_or_key_is_reported_as_such() {
    let facts = parse(
        "# as_of\tHP\t2026-10-06\tHP catalog\nHP\t8870\tModel\t01.25.00\t2026-06-12\tftp.hp.com\n",
    )
    .expect("parses");
    let inv = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| pairs.iter().find(|(key, _)| *key == k).map(|(_, v)| *v)
    };
    assert_eq!(
        (
            find(&facts, inv(&[("system.manufacturer", "ASUS")])),
            find(
                &facts,
                inv(&[("system.manufacturer", "HP"), ("board.product", "8871")])
            ),
            matches!(
                find(
                    &facts,
                    inv(&[("system.manufacturer", "hp"), ("board.product", "8870")])
                ),
                OemMatch::Found(_)
            ),
        ),
        (
            OemMatch::NotOem,
            OemMatch::Unknown { vendor: Vendor::Hp },
            true
        ),
        "the manufacturer comparison ignores case, so lower-case hp is HP"
    );
}
