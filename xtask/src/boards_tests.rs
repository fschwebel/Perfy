use super::*;

const ASUS: Vendor = VENDORS[0];
const MSI: Vendor = VENDORS[1];
const MAXSUN: Vendor = VENDORS[6];

fn vendor(name: &str) -> Vendor {
    *VENDORS.iter().find(|v| v.name == name).expect("vendor")
}

fn day(s: &str) -> i64 {
    iso_days(s).expect("date")
}

fn input(rows: &[&str]) -> String {
    let mut s = format!("{INPUT_HEADER}\n");
    for r in rows {
        s.push_str(r);
        s.push('\n');
    }
    s
}

/// An input with the 12th column, smbios_verified.
fn verified_input(rows: &[&str]) -> String {
    let mut s = format!("{INPUT_HEADER_VERIFIED}\n");
    for r in rows {
        s.push_str(r);
        s.push('\n');
    }
    s
}

fn msi_row(product: &str, rest: &str) -> String {
    format!("MSI\tmodel\t{product}\t{rest}\thttps://download-2.msi.com/bos_exe/mb/7E49v1A9.zip")
}

const CARBON: &str = "MSI\tMPG X870E CARBON WIFI\tMPG X870E CARBON WIFI (MS-7E49)\tX870E\tAM5\tDDR5\t4\t256\t1.A90\t\
                      2026-05-12\thttps://download-2.msi.com/bos_exe/mb/7E49v1A9.zip";

fn parsed(v: &Vendor, rows: &[&str]) -> Parsed {
    parse_input(v, &input(rows), day("2026-10-06")).expect("valid")
}

#[test]
fn a_valid_row_keeps_its_facts_and_drops_the_model_text_and_url() {
    let p = parsed(&MSI, &[CARBON]);
    assert_eq!(
        p.block.rows,
        [Row {
            product: "MPG X870E CARBON WIFI (MS-7E49)".into(),
            chipset: "X870E".into(),
            socket: "AM5".into(),
            memory: Some("DDR5".into()),
            slots: Some(4),
            max_gib: Some(256),
            bios: Some(("1.A90".into(), "2026-05-12".into())),
            verified: true,
        }]
    );
    assert!(p.notes.is_empty(), "{:?}", p.notes);
}

#[test]
fn the_structure_is_checked_strictly() {
    let bad_header = parse_input(&MSI, "vendor\tmodel\n", 0);
    let short_row = parse_input(&MSI, &input(&["MSI\tA\tB"]), 0);
    let other_vendor = parse_input(&ASUS, &input(&[CARBON]), day("2026-10-06"));
    assert!(bad_header.is_err_and(|e| e[0].contains("header")));
    assert!(short_row.is_err_and(|e| e[0].contains("3 fields, not 11")));
    let row = "Maxsun\tm\tMS-X\tB760\tLGA1700\t\t\t\t\t\thttps://www.maxsun.com.cn/x";
    let bad_flag = parse_input(
        &MAXSUN,
        &verified_input(&[&format!("{row}\tmaybe")]),
        day("2026-10-06"),
    );
    let eleven_in_twelve = parse_input(&MAXSUN, &verified_input(&[row]), day("2026-10-06"));
    assert!(bad_flag.is_err_and(|e| e[0].contains("smbios_verified [\"maybe\"]")));
    assert!(eleven_in_twelve.is_err_and(|e| e[0].contains("11 fields, not 12")));
    assert!(other_vendor.is_err_and(|e| e[0].contains("vendor \"MSI\"")));
}

#[test]
fn untrusted_text_unknown_chipsets_wrong_sockets_and_foreign_sources_drop_the_row() {
    let rows = [
        msi_row("MPG X870E CARBON WIFI \u{e9}", "X870\tAM5\t\t\t\t\t"),
        msi_row("<script>alert(1)</script>", "X870\tAM5\t\t\t\t\t"),
        msi_row(&"A".repeat(65), "X870\tAM5\t\t\t\t\t"),
        msi_row("# not a comment", "X870\tAM5\t\t\t\t\t"),
        msi_row("PRO W790 WIFI", "W790\tLGA4677\t\t\t\t\t"),
        msi_row("PRO B650 WIFI", "B650\tLGA1700\t\t\t\t\t"),
        "MSI\tm\tPRO B650 WIFI\tB650\tAM5\t\t\t\t\t\thttp://download-2.msi.com/x".to_owned(),
        "MSI\tm\tPRO B650 WIFI\tB650\tAM5\t\t\t\t\t\thttps://example.com/x".to_owned(),
    ];
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    let p = parsed(&MSI, &refs);
    assert!(p.block.rows.is_empty(), "{:?}", p.block.rows);
    assert_eq!(
        p.notes.iter().filter(|n| n.contains("dropped")).count(),
        8,
        "{:#?}",
        p.notes
    );
}

#[test]
fn implausible_fields_are_emptied_and_reported() {
    let rows = [
        // DDR5 on an AM4 board, 12 slots, 196 GB over 4 slots (49 GB modules: the ASUS typo).
        "ASUS\tm\tROG STRIX B550-F GAMING\tB550\tAM4\tDDR5\t12\t128\t3636\t2026-03-10\thttps://rog.asus.com/x",
        "ASUS\tm\tROG STRIX B660-F GAMING WIFI\tB660\tLGA1700\tDDR5\t4\t196\t3010\t2026-02-01\thttps://rog.asus.com/x",
    ];
    let p = parsed(&ASUS, &rows);
    let r: Vec<(Option<&str>, Option<u32>, Option<u32>)> = p
        .block
        .rows
        .iter()
        .map(|r| (r.memory.as_deref(), r.slots, r.max_gib))
        .collect();
    assert_eq!(
        r,
        [(None, None, Some(128)), (Some("DDR5"), Some(4), None)],
        "rows are sorted by match key"
    );
    assert_eq!(p.notes.len(), 3, "{:#?}", p.notes);
}

#[test]
fn a_bios_release_after_the_as_of_date_or_malformed_is_dropped_from_its_row() {
    let rows = [
        msi_row(
            "PRO B650-P WIFI (MS-7D78)",
            "B650\tAM5\tDDR5\t\t\t1.Q0\t2026-10-30",
        ),
        msi_row(
            "PRO B650M-P (MS-7D77)",
            "B650\tAM5\tDDR5\t\t\t1.Q0 beta\t2026-01-30",
        ),
        msi_row(
            "PRO B650M-A WIFI (MS-7D77)",
            "B650\tAM5\tDDR5\t\t\t1.Q0\t2018-12-31",
        ),
        msi_row("PRO B650M-B (MS-7D77)", "B650\tAM5\tDDR5\t\t\t1.Q0\t"),
    ];
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    let p = parsed(&MSI, &refs);
    assert_eq!(p.block.rows.len(), 4);
    assert!(p.block.rows.iter().all(|r| r.bios.is_none()));
    assert!(p.notes.iter().any(|n| n.contains("after the as-of date")));
}

#[test]
fn duplicates_by_product_are_merged_and_conflicting_chipsets_dropped() {
    let rows = [
        // The same board on two BIOS lines: the BIOS release differs, so no single release is kept.
        msi_row(
            "PRO B660M-A CEC WIFI DDR4 (MS-7D37)",
            "B660\tLGA1700\tDDR4\t\t\t1.O0\t2026-08-20",
        ),
        msi_row(
            "PRO  B660M-A CEC WIFI DDR4 (MS-7D37)",
            "B660\tLGA1700\tDDR4\t\t\t2.G0\t2026-08-21",
        ),
        msi_row(
            "pro b660m-a cec wifi ddr4(MS-7D37)",
            "B660\tLGA1700\tDDR4\t\t\t1.O0\t2026-08-20",
        ),
        msi_row("MEG X670 ACE (MS-7D69)", "X670\tAM5\tDDR5\t\t\t\t"),
        msi_row("MEG X670 ACE (MS-7D69)", "X670E\tAM5\tDDR5\t\t\t\t"),
    ];
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    let p = parsed(&MSI, &refs);
    assert_eq!(p.block.rows.len(), 1, "{:?}", p.block.rows);
    let r = &p.block.rows[0];
    assert_eq!(
        (r.product.as_str(), r.memory.as_deref(), r.bios.clone()),
        ("PRO B660M-A CEC WIFI DDR4 (MS-7D37)", Some("DDR4"), None),
        "spaces collapsed; equal fields kept, the differing BIOS dropped"
    );
    assert!(p.notes.iter().any(|n| n.contains("two chipsets")));
}

#[test]
fn the_assisted_gigabyte_sessions_dashes_read_as_absent_facts() {
    let gigabyte = VENDORS[2];
    let p = parse_input(
        &gigabyte,
        &input(&[
            "Gigabyte\tB650M GAMING PLUS (rev. 1.x)\tB650M GAMING PLUS\tB650\tAM5\tDDR5\t2\t96\t-\t-\t\
             https://www.gigabyte.com/Motherboard/B650M-GAMING-PLUS-rev-1x/support",
            "Gigabyte\tX870E AORUS MASTER\tX870E AORUS MASTER\tX870E\tAM5\t-\t-\t-\tF6\t2025-04-11\t\
             https://www.gigabyte.com/Motherboard/X870E-AORUS-MASTER/support",
        ]),
        day("2026-10-06"),
    )
    .expect("valid");
    let got: Vec<_> = p
        .block
        .rows
        .iter()
        .map(|r| (r.memory.clone(), r.slots, r.max_gib, r.bios.clone()))
        .collect();
    assert_eq!(
        got,
        [
            (Some("DDR5".to_owned()), Some(2), Some(96), None),
            (
                None,
                None,
                None,
                Some(("F6".to_owned(), "2025-04-11".to_owned()))
            )
        ]
    );
    assert!(p.notes.is_empty(), "{:?}", p.notes);
}

#[test]
fn match_keys_ignore_case_and_spaces() {
    assert_eq!(
        match_key("MAG Z490 TOMAHAWK (MS-7C80)"),
        match_key("mag z490 tomahawk(MS-7C80)")
    );
    assert_ne!(match_key("PRO B650-P WIFI"), match_key("PRO B650-P"));
}

#[test]
fn the_rendered_file_parses_back_to_the_same_blocks() {
    let msi = parsed(
        &MSI,
        &[
            CARBON,
            &msi_row("PRO B650M-B (MS-7D77)", "B650\tAM5\t\t\t\t\t"),
        ],
    )
    .block;
    let text = render(&[msi]);
    assert!(text.contains(
        "# as_of\tMSI\t2026-10-06\tofficial MSI BIOS release notes and user guides on download-2.msi.com\n"
    ));
    assert!(text.contains("MSI\tPRO B650M-B (MS-7D77)\tB650\tAM5\t-\t-\t-\t-\t-\tyes\n"));
    let back = parse_output(&text).expect("parses");
    assert_eq!(render(&back), text);
}

#[test]
fn a_vendor_without_input_keeps_its_committed_rows_and_an_input_needs_an_as_of_date() {
    let dir = std::env::temp_dir().join(format!("perfy-xtask-boards-{}", std::process::id()));
    let committed = render(&[parsed(&MSI, &[CARBON]).block]);
    let kept = build(&dir, Some(&committed), &[], day("2026-10-07"));
    let asus = dir.join("boards").join("asus");
    std::fs::create_dir_all(&asus).expect("dir");
    std::fs::write(
        asus.join("asus.tsv"),
        input(&["ASUS\tm\tPRIME B650-PLUS\tB650\tAM5\tDDR5\t4\t192\t3201\t2026-08-01\thttps://www.asus.com/x"]),
    )
    .expect("write");
    let without = build(&dir, Some(&committed), &[], day("2026-10-07"));
    std::fs::write(asus.join("as_of.txt"), "2026-10-06\n").expect("write");
    let with = build(&dir, Some(&committed), &[], day("2026-10-07"));
    let future = build(&dir, Some(&committed), &[], day("2026-10-05"));
    let _ = std::fs::remove_dir_all(&dir);
    let (blocks, notes) = kept.expect("builds");
    assert_eq!(render(&blocks), committed);
    assert!(notes.iter().any(|n| n.starts_with("MSI: no input")));
    assert!(without.is_err_and(|e| e.iter().any(|m| m.contains("--as-of ASUS="))));
    let (blocks, notes) = with.expect("builds");
    assert_eq!(blocks.len(), 2);
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("ASUS: 1 boards as of 2026-10-06 (AM5 1)"))
    );
    assert!(future.is_err_and(|e| e.iter().any(|m| m.contains("after today"))));
}

#[test]
fn the_smbios_verified_column_marks_products_and_a_missing_product_falls_back_to_the_model_unverified()
 {
    let p = parse_input(
        &MAXSUN,
        &verified_input(&[
            "Maxsun\tMS-Milestone B760M D5\tSK-LCB B760M\tB760\tLGA1700\tDDR5\t2\t96\tB2.1G\t2026-03-01\t\
             https://www.maxsun.com.cn/2023/0101/1.html\tyes",
            "Maxsun\tMS-iCraft B850 AIGA\tMS-iCraft B850 AIGA\tB850\tAM5\tDDR5\t4\t256\tE2.3D\t2026-07-23\t\
             https://www.maxsun.com.cn/2025/1122/6685.html\tno",
            "Maxsun\tMS-Challenger H410M\t\tH410\tLGA1200\tDDR4\t\t\tB2.7G\t2021-01-14\t\
             https://www.maxsun.com.cn/2020/0602/5514.html\tno",
            "Maxsun\tMS-Terminator B550M\t\tB550\tAM4\tDDR4\t2\t64\tB6.0G\t2026-06-09\t\
             https://www.maxsun.com.cn/2020/0615/5521.html\tyes",
        ]),
        day("2026-10-06"),
    )
    .expect("valid");
    let got: Vec<(&str, bool)> = p
        .block
        .rows
        .iter()
        .map(|r| (r.product.as_str(), r.verified))
        .collect();
    assert_eq!(
        got,
        [
            ("MS-Challenger H410M", false),
            ("MS-iCraft B850 AIGA", false),
            ("MS-Terminator B550M", false),
            ("SK-LCB B760M", true),
        ],
        "an empty product is never verified, even when marked yes"
    );
    let text = render(&[p.block]);
    assert!(
        text.contains("Maxsun\tSK-LCB B760M\tB760\tLGA1700\tDDR5\t2\t96\tB2.1G\t2026-03-01\tyes\n")
    );
    assert!(text.contains(
        "Maxsun\tMS-Challenger H410M\tH410\tLGA1200\tDDR4\t-\t-\tB2.7G\t2021-01-14\tno\n"
    ));
    assert_eq!(render(&parse_output(&text).expect("parses")), text);
}

#[test]
fn workstation_business_and_embedded_chipsets_are_in_scope_and_soc_boards_are_dropped() {
    let row = |product: &str, chipset: &str, socket: &str| {
        format!(
            "Supermicro\t{product}\t{product}\t{chipset}\t{socket}\tDDR5\t4\t128\t5.3\t2026-06-04\t\
             https://www.supermicro.com/en/products/motherboard/{product}\tno"
        )
    };
    let rows = [
        row("X13SAE-F", "W680", "LGA1700"),
        row("X13SAW-F", "R680E", "LGA1700"),
        row("X13SAQ", "Q670E", "LGA1700"),
        row("X14SAE-F", "W880", "LGA1851"),
        row("C9Q870-M", "Q870", "LGA1851"),
        row("X12SCA-F", "W480", "LGA1200"),
        row("X13SAV-PS", "", "LGA1700"),
        row("H13SRD-F", "SoC", "AM5"),
        row("X13SAE", "W680", "LGA1851"),
    ];
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    let p = parse_input(
        &vendor("Supermicro"),
        &verified_input(&refs),
        day("2026-10-06"),
    )
    .expect("valid");
    let got: Vec<(&str, &str)> = p
        .block
        .rows
        .iter()
        .map(|r| (r.product.as_str(), r.socket.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("C9Q870-M", "LGA1851"),
            ("X12SCA-F", "LGA1200"),
            ("X13SAE-F", "LGA1700"),
            ("X13SAQ", "LGA1700"),
            ("X13SAW-F", "LGA1700"),
            ("X14SAE-F", "LGA1851"),
        ]
    );
    assert_eq!(
        p.notes.iter().filter(|n| n.contains("dropped")).count(),
        3,
        "{:#?}",
        p.notes
    );
}

#[test]
fn a_merged_product_is_verified_when_any_row_read_it_in_smbios_and_keeps_that_spelling() {
    let p = parse_input(
        &MAXSUN,
        &verified_input(&[
            "Maxsun\tMS-Challenger B650M V2\tms-challenger  b650m\tB650\tAM5\tDDR5\t2\t96\tB1.5G\t2026-01-04\t\
             https://www.maxsun.com.cn/a.html\tno",
            "Maxsun\tMS-Challenger B650M (Model Ver:V3)\tMS-Challenger B650M\tB650\tAM5\tDDR5\t2\t96\tB1.7G\t\
             2026-06-04\thttps://www.maxsun.com.cn/b.html\tyes",
            "Maxsun\tMS-Challenger B850M\tMS-Challenger B850M\tB850\tAM5\tDDR5\t2\t96\t\t\t\
             https://www.maxsun.com.cn/c.html\tno",
            "Maxsun\tMS-Challenger B850M V2\tMS-Challenger B850M\tB850\tAM5\tDDR5\t2\t96\t\t\t\
             https://www.maxsun.com.cn/d.html\tno",
        ]),
        day("2026-10-06"),
    )
    .expect("valid");
    let got: Vec<(&str, bool, bool)> = p
        .block
        .rows
        .iter()
        .map(|r| (r.product.as_str(), r.verified, r.bios.is_some()))
        .collect();
    assert_eq!(
        got,
        [
            ("MS-Challenger B650M", true, false),
            ("MS-Challenger B850M", false, false)
        ],
        "the revisions' differing BIOS releases are dropped"
    );
}

#[test]
fn a_committed_file_without_the_product_verified_column_reads_as_verified() {
    let legacy = "# as_of\tMSI\t2026-10-06\tofficial MSI source\n\
                  vendor\tproduct\tchipset\tsocket\tmemory\tslots\tmax_gib\tbios_version\tbios_date\n\
                  MSI\tPRO B650M-B (MS-7D77)\tB650\tAM5\t-\t-\t-\t-\t-\n";
    let blocks = parse_output(legacy).expect("parses");
    assert!(blocks[0].rows[0].verified);
    assert!(parse_output(&legacy.replace("\t-\n", "\t-\tperhaps\n")).is_err());
}

/// A folder of the temporary directory with one vendor's input, removed when dropped.
struct InputDir(std::path::PathBuf);

impl InputDir {
    fn new(name: &str, dir: &str, file: &str, text: &str, as_of: &str) -> InputDir {
        let root =
            std::env::temp_dir().join(format!("perfy-xtask-boards-{name}-{}", std::process::id()));
        let folder = root.join("boards").join(dir);
        std::fs::create_dir_all(&folder).expect("dir");
        std::fs::write(folder.join(file), text).expect("write");
        if !as_of.is_empty() {
            std::fs::write(folder.join("as_of.txt"), as_of).expect("write");
        }
        InputDir(root)
    }

    fn build(&self, committed: &str) -> (Vec<Block>, Vec<String>) {
        build(&self.0, Some(committed), &[], day("2027-01-02")).expect("builds")
    }
}

impl Drop for InputDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Memory<'a> = (Option<&'a str>, Option<u32>, Option<u32>);

fn memory_of<'b>(blocks: &'b [Block], product: &str) -> Memory<'b> {
    let r = blocks[0]
        .rows
        .iter()
        .find(|r| r.product == product)
        .unwrap_or_else(|| panic!("{product}"));
    (r.memory.as_deref(), r.slots, r.max_gib)
}

/// Item 724: a refresh that does not read the user guides keeps what they said, for the same board only.
#[test]
fn an_empty_memory_field_keeps_the_committed_value_of_the_same_board() {
    let board = |product: &str, memory: &str, bios: &str| {
        msi_row(product, &format!("B650\tAM5\t{memory}\t{bios}"))
    };
    let committed = [
        board("SAME (MS-7E01)", "DDR5\t4\t256", "1.A0\t2026-05-01"),
        board("LINE (MS-7E01)", "DDR5\t4\t256", "1.A0\t2026-05-01"),
        board("PART (MS-7E02)", "DDR5\t4\t256", "1.A0\t2026-05-01"),
        board("REVISED (MS-7E03)", "DDR5\t4\t256", "1.A0\t2026-05-01"),
        board("BARE (MS-7E04)", "\t\t", "1.A0\t2026-05-01"),
        msi_row("CHIPSET (MS-7E05)", "B650\tAM5\tDDR5\t4\t256\t\t"),
    ];
    let refs: Vec<&str> = committed.iter().map(String::as_str).collect();
    let committed = render(&[parsed(&MSI, &refs).block]);
    let new = [
        board("same (MS-7E01)", "\t\t", "1.B0\t2026-12-01"),
        // Another board on the same MS code: a new BIOS line.
        board("LINE (MS-7E01)", "\t\t", "2.A0\t2026-12-01"),
        board("PART (MS-7E02)", "DDR5\t4\t", "1.B0\t2026-12-01"),
        board("REVISED (MS-7E03)", "DDR5\t2\t", "1.B0\t2026-12-01"),
        board("BARE (MS-7E04)", "\t\t", "1.B0\t2026-12-01"),
        msi_row("CHIPSET (MS-7E05)", "B650E\tAM5\t\t\t\t\t"),
        board("NEW (MS-7E06)", "\t\t", "1.B0\t2026-12-01"),
    ];
    let refs: Vec<&str> = new.iter().map(String::as_str).collect();
    let dir = InputDir::new("memory", "msi", "msi.tsv", &input(&refs), "2027-01-01\n");
    let (blocks, notes) = dir.build(&committed);
    assert_eq!(blocks[0].as_of, "2027-01-01");
    let none: Memory<'_> = (None, None, None);
    for (product, expected) in [
        ("same (MS-7E01)", (Some("DDR5"), Some(4), Some(256))),
        ("LINE (MS-7E01)", none),
        ("PART (MS-7E02)", (Some("DDR5"), Some(4), Some(256))),
        ("REVISED (MS-7E03)", (Some("DDR5"), Some(2), None)),
        ("BARE (MS-7E04)", none),
        ("CHIPSET (MS-7E05)", none),
        ("NEW (MS-7E06)", none),
    ] {
        assert_eq!(memory_of(&blocks, product), expected, "{product}");
    }
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("MSI: 2 boards keep a committed")),
        "{notes:#?}"
    );
}

/// A value that two rows of one product state differently was stated: the committed one does not come back.
#[test]
fn conflicting_memory_fields_stay_empty_whatever_the_committed_file_says() {
    let row = |slots: &str| {
        format!(
            "Maxsun\tm\tMS-X B650M\tB650\tAM5\tDDR5\t{slots}\t\t\t\thttps://www.maxsun.com.cn/a.html\tno"
        )
    };
    let parse = |rows: &[&str]| parse_input(&MAXSUN, &verified_input(rows), day("2026-10-06"));
    let committed = render(&[parse(&[&row("2")]).expect("valid").block]);
    let (two, four) = (row("2"), row("4"));
    let dir = InputDir::new(
        "conflict",
        "maxsun",
        "maxsun.tsv",
        &verified_input(&[&two, &four]),
        "2027-01-01",
    );
    let (blocks, _) = dir.build(&committed);
    assert_eq!(memory_of(&blocks, "MS-X B650M"), (Some("DDR5"), None, None));
}

/// Item 724: NZXT's fetcher found no article after the site changed and wrote the header alone.
#[test]
fn an_input_without_rows_keeps_the_committed_boards_and_date() {
    let committed = render(&[parsed(&MSI, &[CARBON]).block]);
    let header_only = InputDir::new("empty", "msi", "msi.tsv", &input(&[]), "");
    let unusable = InputDir::new(
        "unusable",
        "msi",
        "msi.tsv",
        &input(&[&msi_row("PRO W790 WIFI", "W790\tLGA4677\t\t\t\t\t")]),
        "2027-01-01",
    );
    for dir in [header_only, unusable] {
        let (blocks, notes) = dir.build(&committed);
        assert_eq!(render(&blocks), committed);
        assert!(
            notes
                .iter()
                .any(|n| n.contains("kept 1 boards as of 2026-10-06")),
            "{notes:#?}"
        );
    }
}

#[test]
fn what_an_input_loses_against_the_committed_file_is_reported() {
    let board =
        |product: &str, bios: &str| msi_row(product, &format!("B650\tAM5\tDDR5\t4\t256\t{bios}"));
    let committed = [
        board("GONE (MS-7E01)", "1.A0\t2026-05-01"),
        board("EMPTIED (MS-7E02)", "1.A0\t2026-05-01"),
        board("OLDER (MS-7E03)", "1.B0\t2026-05-01"),
        board("NEWER (MS-7E04)", "1.A0\t2026-05-01"),
        board("OTHER (MS-7E05)", "1.A0\t2026-05-01"),
    ];
    let refs: Vec<&str> = committed.iter().map(String::as_str).collect();
    let committed = render(&[parsed(&MSI, &refs).block]);
    let new = [
        board("EMPTIED (MS-7E02)", "\t"),
        board("OLDER (MS-7E03)", "1.A0\t2026-01-01"),
        board("NEWER (MS-7E04)", "1.B0\t2026-12-01"),
        msi_row(
            "OTHER (MS-7E05)",
            "Z690\tLGA1700\tDDR5\t4\t256\t1.A0\t2026-05-01",
        ),
    ];
    let refs: Vec<&str> = new.iter().map(String::as_str).collect();
    let dir = InputDir::new("losses", "msi", "msi.tsv", &input(&refs), "2027-01-01");
    let (_, notes) = dir.build(&committed);
    for expected in [
        "MSI: 1 committed rows are not in the input: GONE (MS-7E01)",
        "MSI: 1 rows lose their BIOS release: EMPTIED (MS-7E02)",
        "MSI: 1 rows list an older BIOS release than the committed one: OLDER (MS-7E03) (2026-01-01, was 2026-05-01)",
        "MSI: 1 boards name another chipset than the committed row: OTHER (MS-7E05) (Z690, was B650)",
    ] {
        assert!(
            notes.iter().any(|n| n == expected),
            "{expected}: {notes:#?}"
        );
    }
    assert!(!notes.iter().any(|n| n.contains("NEWER")), "{notes:#?}");
}
