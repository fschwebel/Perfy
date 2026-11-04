use super::*;
use perfy_model::status::ReasonCode;

fn facts(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn eval(cond: &str, list: &[(&str, &str)]) -> Truth {
    let f = facts(list);
    let c = Cond::parse(cond).unwrap_or_else(|e| panic!("{cond}: {e}"));
    c.eval(&Machine {
        facts: Some(&f),
        sources: None,
    })
}

const X3D: [(&str, &str); 6] = [
    ("cpu.vendor", "AuthenticAMD"),
    ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
    ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
    ("gpu.0.device", "1002:7550"),
    ("gpu.count", "2"),
    ("memory.0.size", "32 GiB"),
];

#[test]
fn the_three_valued_logic_follows_its_tables() {
    use Truth::*;
    for (a, b, and, or) in [
        (True, True, True, True),
        (True, False, False, True),
        (True, Unknown, Unknown, True),
        (False, Unknown, False, Unknown),
        (Unknown, Unknown, Unknown, Unknown),
        (False, False, False, False),
    ] {
        assert_eq!(a.and(b), and, "{a:?} and {b:?}");
        assert_eq!(b.and(a), and, "{b:?} and {a:?}");
        assert_eq!(a.or(b), or, "{a:?} or {b:?}");
        assert_eq!(b.or(a), or, "{b:?} or {a:?}");
    }
    assert_eq!(Unknown.negate(), Unknown);
    assert_eq!(True.negate(), False);
}

#[test]
fn comparisons_read_strings_numbers_and_byte_units() {
    assert_eq!(eval(r#"cpu.vendor = "AuthenticAMD""#, &X3D), Truth::True);
    assert_eq!(eval(r#"cpu.vendor != "AuthenticAMD""#, &X3D), Truth::False);
    assert_eq!(eval(r#"any(gpu.*.device ^= "1002:")"#, &X3D), Truth::True);
    assert_eq!(eval(r#"any(gpu.*.device ^= "10DE:")"#, &X3D), Truth::False);
    assert_eq!(eval("gpu.count >= 1", &X3D), Truth::True);
    assert_eq!(eval("gpu.count = 2", &X3D), Truth::True);
    assert_eq!(eval("memory.0.size >= 32 GiB", &X3D), Truth::True);
    assert_eq!(eval("memory.0.size > 32 GiB", &X3D), Truth::False);
    // A byte-unit fact against a plain number is unknown (the author forgot the unit); a bare number compares in
    // bytes with a byte unit (the *_bytes facts).
    assert_eq!(eval("memory.0.size >= 32", &X3D), Truth::Unknown);
    assert_eq!(eval("gpu.count >= 1 KiB", &X3D), Truth::False);
    assert_eq!(
        eval(
            "memory.0.speed >= 64 MiB",
            &[("memory.0.speed", "6000 MT/s")]
        ),
        Truth::Unknown
    );
    assert_eq!(
        eval("any(cpu.pkg*.ccd*.l3_bytes >= 64 MiB)", &X3D),
        Truth::True
    );
    assert_eq!(
        eval(
            r#"cpu.vendor = "AuthenticAMD" and any(cpu.pkg*.ccd*.l3_bytes >= 64 MiB) and any(cpu.pkg*.ccd*.l3_bytes < 64 MiB)"#,
            &X3D
        ),
        Truth::True
    );
    assert_eq!(eval("count(cpu.pkg0.ccd*.l3_bytes) = 2", &X3D), Truth::True);
    assert_eq!(eval("count(disk.*.class) = 0", &X3D), Truth::True);
    assert_eq!(eval("has(bios.version)", &X3D), Truth::False);
    assert_eq!(eval("has(gpu.*.device)", &X3D), Truth::True);
    assert_eq!(eval("always", &[]), Truth::True);
}

#[test]
fn a_missing_fact_is_unknown_and_not_keeps_it_unknown() {
    assert_eq!(eval(r#"cpu.hybrid = "yes""#, &X3D), Truth::Unknown);
    assert_eq!(eval(r#"not cpu.hybrid = "yes""#, &X3D), Truth::Unknown);
    assert_eq!(
        eval(r#"cpu.hybrid = "yes" or cpu.vendor = "AuthenticAMD""#, &X3D),
        Truth::True
    );
    assert_eq!(
        eval(
            r#"cpu.hybrid = "yes" and cpu.vendor = "GenuineIntel""#,
            &X3D
        ),
        Truth::False
    );
    assert_eq!(eval("any(display.*.vrr >= 1)", &X3D), Truth::Unknown);
    // Without an inventory every atom but always is unknown, has and count included.
    let none = Machine::NONE;
    for c in [
        "has(cpu.name)",
        "count(gpu.*.device) = 0",
        "cpu.smt = \"yes\"",
    ] {
        assert_eq!(
            Cond::parse(c).expect("parses").eval(&none),
            Truth::Unknown,
            "{c}"
        );
    }
}

#[test]
fn where_ties_the_keys_of_one_instance() {
    let two = [
        ("gpu.0.device", "1002:13C0"),
        ("gpu.0.kind", "integrated"),
        ("gpu.1.device", "10DE:2684"),
        ("gpu.1.kind", "discrete"),
        ("gpu.4.device", "1002:7550"),
        ("gpu.count", "3"),
    ];
    let amd_card = r#"any(gpu.* where device ^= "1002:" and kind = "discrete")"#;
    // gpu.4 is an AMD device without a kind: unknown, and gpu.0 is AMD but integrated.
    assert_eq!(eval(amd_card, &two), Truth::Unknown);
    let mut with_kind = two.to_vec();
    with_kind.push(("gpu.4.kind", "discrete"));
    assert_eq!(eval(amd_card, &with_kind), Truth::True);
    assert_eq!(
        eval(
            r#"any(gpu.* where device ^= "10DE:" and kind = "discrete")"#,
            &two
        ),
        Truth::True
    );
    assert_eq!(
        eval(r#"any(gpu.* where device ^= "8086:")"#, &two),
        Truth::False
    );
    assert_eq!(
        eval(r#"count(gpu.* where kind = "discrete") = 1"#, &two),
        Truth::True
    );
    assert_eq!(
        eval(r#"count(gpu.* where kind = "discrete") >= 2"#, &with_kind),
        Truth::True
    );
    assert_eq!(
        eval(r#"any(disk.* where class = "nvme")"#, &two),
        Truth::Unknown
    );
    assert_eq!(
        eval(r#"count(disk.* where class = "nvme") = 0"#, &two),
        Truth::True
    );
    // Nested patterns and keys deeper than one segment.
    let slots = [
        ("memory.slot.0.populated", "yes"),
        ("memory.slot.0.bank", "P0 CHANNEL A"),
        ("memory.slot.1.populated", "no"),
    ];
    assert_eq!(
        eval(
            r#"count(memory.slot.* where populated = "yes") = 1"#,
            &slots
        ),
        Truth::True
    );
    for bad in [
        r#"any(gpu where kind = "x")"#,
        r#"any(gpu.* where)"#,
        r#"any(gpu.* where kind = "x""#,
        r#"count(gpu.* where kind = "x")"#,
        "where = \"x\"",
    ] {
        assert!(Cond::parse(bad).is_err(), "{bad} parses");
    }
    let c = Cond::parse(amd_card).expect("parses");
    assert_eq!(
        c.required_texts(),
        [
            ("gpu.*.device".to_owned(), Op::Prefix, "1002:".to_owned()),
            ("gpu.*.kind".to_owned(), Op::Eq, "discrete".to_owned())
        ]
    );
}

#[test]
fn a_source_state_is_read_from_the_merged_status() {
    let mut sources = BTreeMap::new();
    sources.insert("presentmon".to_owned(), SourceStatus::Ok);
    sources.insert(
        "pawnio".to_owned(),
        SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: String::new(),
        },
    );
    let m = Machine {
        facts: None,
        sources: Some(&sources),
    };
    let t = |c: &str| Cond::parse(c).expect("parses").eval(&m);
    assert_eq!(t("source(presentmon) ok"), Truth::True);
    assert_eq!(t("source(pawnio) ok"), Truth::False);
    assert_eq!(t("source(pawnio) unavailable"), Truth::True);
    assert_eq!(t("source(pdh-cpu) ok"), Truth::Unknown);
}

#[test]
fn patterns_match_one_index_per_star() {
    assert!(matches("cpu.pkg*.ccd*.l3_bytes", "cpu.pkg0.ccd12.l3_bytes"));
    assert!(matches("gpu.*.kind", "gpu.3.kind"));
    assert!(!matches("gpu.*.kind", "gpu.x.kind"));
    assert!(!matches("gpu.*.kind", "gpu..kind"));
    assert!(!matches("gpu.*.kind", "gpu.0.kind.extra"));
    assert!(!matches("gpu.*", "gpu.0.kind"));
    assert!(matches(
        "memory.slot.*.populated",
        "memory.slot.3.populated"
    ));
}

#[test]
fn malformed_conditions_are_errors() {
    for bad in [
        "",
        "and",
        "cpu.vendor",
        "cpu.vendor =",
        "cpu.vendor = AuthenticAMD",
        "cpu.vendor > \"x\"",
        "gpu.*.kind = \"discrete\"",
        "Cpu.vendor = \"x\"",
        "has(cpu.name",
        "count(gpu.*.device) = 1.5",
        "count(gpu.*.device) ^= 1",
        "source(pawnio)",
        "source(Paw nio) ok",
        "(always",
        "always)",
        "cpu.vendor = \"unterminated",
        "x.y >= 1.2.3",
        "x.y >= 64 Hz",
        "caf\u{e9} = \"x\"",
        "not",
        "a = \"x\" or",
    ] {
        assert!(Cond::parse(bad).is_err(), "{bad:?} parses");
    }
    let deep = format!("{}always{}", "(".repeat(40), ")".repeat(40));
    assert!(Cond::parse(&deep).is_err());
    let nots = format!("{}always", "not ".repeat(20));
    assert!(Cond::parse(&nots).is_err());
    let many = vec!["always"; 70].join(" or ");
    assert!(Cond::parse(&many).is_err());
    assert!(Cond::parse(&"a".repeat(MAX_TEXT + 1)).is_err());
}

#[test]
fn hostile_fact_values_never_hold_a_number() {
    for value in [
        "NaN",
        "inf",
        "-inf",
        "1e400",
        "99999999999999999999999999999999",
        "6000  MT/s",
        "",
        "  ",
        "\u{202e}12",
        "12 GiB extra",
    ] {
        let f = [("gpu.count", value)];
        assert_eq!(eval("gpu.count >= 1", &f), Truth::Unknown, "{value:?}");
    }
    assert_eq!(eval("x.y >= 0", &[("x.y", "-0.5")]), Truth::False);
    assert_eq!(eval("x.y < 0", &[("x.y", "-0.5")]), Truth::True);
}

#[test]
fn required_texts_name_the_positive_vendor_atoms() {
    let c = Cond::parse(
        r#"cpu.vendor = "GenuineIntel" and not cpu.hybrid = "no" and any(gpu.*.device ^= "10DE:")"#,
    )
    .expect("parses");
    let found = c.required_texts();
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].2, "GenuineIntel");
    assert_eq!(found[1].2, "10DE:");
}

/// A random condition of the grammar (or random bytes), a random fact set and random source states.
fn random_condition(rng: &mut perfy_testkit::Rng) -> String {
    const KEYS: [&str; 8] = [
        "cpu.vendor",
        "cpu.smt",
        "gpu.count",
        "gpu.*.device",
        "cpu.pkg*.ccd*.l3_bytes",
        "memory.0.size",
        "x.y",
        "display.*.vrr",
    ];
    const PIECES: [&str; 27] = [
        "and",
        "or",
        "not",
        "(",
        ")",
        "always",
        "has(",
        "any(",
        "count(",
        "source(",
        "=",
        "!=",
        "^=",
        ">",
        ">=",
        "<",
        "<=",
        "\"AuthenticAMD\"",
        "\"1002:\"",
        "64",
        "MiB",
        "ok",
        "unavailable",
        "-3.5",
        "where",
        "gpu.*",
        "device",
    ];
    if rng.chance(0.05) {
        let len = rng.below(64) as usize;
        let bytes = rng.bytes(len);
        return String::from_utf8_lossy(&bytes).into_owned();
    }
    let n = rng.below(16) as usize + 1;
    (0..n)
        .map(|_| {
            if rng.chance(0.4) {
                KEYS[rng.below(KEYS.len() as u64) as usize]
            } else {
                PIECES[rng.below(PIECES.len() as u64) as usize]
            }
        })
        .collect::<Vec<_>>()
        .join(if rng.chance(0.5) { " " } else { "" })
}

fn random_facts(rng: &mut perfy_testkit::Rng) -> BTreeMap<String, String> {
    const VALUES: [&str; 12] = [
        "AuthenticAMD",
        "GenuineIntel",
        "yes",
        "no",
        "100663296",
        "33554432",
        "32 GiB",
        "NaN",
        "-1",
        "1002:7550",
        "\u{202e}<b>x</b>",
        "18446744073709551616",
    ];
    let mut f = BTreeMap::new();
    for _ in 0..rng.below(12) {
        let key = match rng.below(6) {
            0 => "cpu.vendor".to_owned(),
            1 => format!("cpu.pkg{}.ccd{}.l3_bytes", rng.below(3), rng.below(20)),
            2 => format!("gpu.{}.device", rng.below(70)),
            3 => "gpu.count".to_owned(),
            4 => "memory.0.size".to_owned(),
            _ => "x.y".to_owned(),
        };
        f.insert(
            key,
            VALUES[rng.below(VALUES.len() as u64) as usize].to_owned(),
        );
    }
    f
}

fn property(cases: u64, name: &str) {
    perfy_testkit::check(name, cases, |rng, _| {
        let text = random_condition(rng);
        let facts = random_facts(rng);
        let mut sources = BTreeMap::new();
        sources.insert("presentmon".to_owned(), SourceStatus::Ok);
        let machine = Machine {
            facts: rng.chance(0.9).then_some(&facts),
            sources: rng.chance(0.5).then_some(&sources),
        };
        if let Ok(c) = Cond::parse(&text) {
            let t = c.eval(&machine);
            // not is an involution on the three values, and a condition without facts is never false unless it
            // reads only always.
            if Cond::Not(Box::new(c.clone())).eval(&machine) != t.negate() {
                return Err(format!("not of {text}"));
            }
            if c.eval(&Machine::NONE) == Truth::False && !text.contains("always") {
                return Err(format!("{text} is false without facts"));
            }
        }
        Ok(())
    });
}

#[test]
fn random_conditions_and_facts_never_panic() {
    property(20_000, "learn-cond");
}

/// The slow campaign: 10^6 random conditions over random fact sets (docs/dev/testing.md, slow tier).
#[test]
fn slow_a_million_random_conditions_and_facts_never_panic() {
    property(1_000_000, "learn-cond-slow");
}
