#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::{Rng, check};

fn pos(line: u32, column: u32) -> Pos {
    Pos { line, column }
}

fn int(v: i64) -> Value {
    Value::Scalar(Scalar::Integer(v))
}

fn float(v: f64) -> Value {
    Value::Scalar(Scalar::Float(v))
}

fn string(v: &str) -> Value {
    Value::Scalar(Scalar::String(v.to_owned()))
}

fn boolean(v: bool) -> Value {
    Value::Scalar(Scalar::Boolean(v))
}

fn entry(key: &str, value: Value, line: u32, column: u32) -> Entry {
    Entry {
        key: key.to_owned(),
        value,
        pos: pos(line, column),
    }
}

/// Single root value of a one-line document `a = <value>`.
fn value_of(text: &str) -> Value {
    let doc = parse(text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
    assert_eq!(doc.root.len(), 1, "{text:?}");
    doc.root[0].value.clone()
}

fn rejects(text: &str) -> ParseError {
    match parse(text) {
        Ok(doc) => panic!("{text:?} was accepted as {doc:?}"),
        Err(e) => e,
    }
}

/// Removes positions, so that documents from different sources compare by content.
fn content(doc: &Document) -> Document {
    let strip = |entries: &[Entry]| -> Vec<Entry> {
        entries
            .iter()
            .map(|e| Entry {
                pos: Pos::default(),
                ..e.clone()
            })
            .collect()
    };
    Document {
        root: strip(&doc.root),
        tables: doc
            .tables
            .iter()
            .map(|t| Table {
                name: t.name.clone(),
                pos: Pos::default(),
                entries: strip(&t.entries),
            })
            .collect(),
    }
}

/// Content comparison that tells -0.0 from 0.0 (Debug prints floats in a form unique per value).
fn same_content(a: &Document, b: &Document) -> bool {
    format!("{:?}", content(a)) == format!("{:?}", content(b))
}

// ---------------------------------------------------------------------------------------------------------------
// Accepted grammar, one rule per test.

#[test]
fn empty_and_blank_documents_are_empty() {
    for text in [
        "",
        "\n",
        "\r\n",
        "   \t\n\n",
        "# only a comment",
        "# a\n  # b\r\n\n",
        "\u{feff}",
        "\u{feff}# c\n",
    ] {
        assert_eq!(parse(text).unwrap(), Document::default(), "{text:?}");
    }
}

#[test]
fn root_entries_keep_source_order_and_positions() {
    let doc = parse("b = 1\n  a = 2 # trailing comment\n\tc=3").unwrap();
    assert_eq!(
        doc.root,
        vec![
            entry("b", int(1), 1, 1),
            entry("a", int(2), 2, 3),
            entry("c", int(3), 3, 2)
        ]
    );
}

#[test]
fn tables_collect_the_following_entries() {
    let doc = parse("top = true\n[one]\nx = 1\n[ two ] # comment\ny = 2\nz = 3\n").unwrap();
    assert_eq!(doc.root, vec![entry("top", boolean(true), 1, 1)]);
    assert_eq!(
        doc.tables,
        vec![
            Table {
                name: "one".into(),
                pos: pos(2, 1),
                entries: vec![entry("x", int(1), 3, 1)]
            },
            Table {
                name: "two".into(),
                pos: pos(4, 1),
                entries: vec![entry("y", int(2), 5, 1), entry("z", int(3), 6, 1)],
            },
        ]
    );
}

#[test]
fn empty_tables_are_kept() {
    let doc = parse("[a]\n[b]\n").unwrap();
    let names: Vec<&str> = doc.tables.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(doc.tables.iter().all(|t| t.entries.is_empty()));
}

#[test]
fn bare_keys_use_letters_digits_underscore_and_hyphen() {
    let doc = parse("A-b_9 = 1\n1234 = 2\n-_- = 3\n").unwrap();
    let keys: Vec<&str> = doc.root.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["A-b_9", "1234", "-_-"]);
}

#[test]
fn crlf_and_lf_line_ends_are_equivalent() {
    let lf = parse("a = 1\n[t]\nb = [1,\n2]\n").unwrap();
    let crlf = parse("a = 1\r\n[t]\r\nb = [1,\r\n2]\r\n").unwrap();
    assert_eq!(lf, crlf);
}

#[test]
fn a_leading_byte_order_mark_is_skipped() {
    assert_eq!(
        parse("\u{feff}a = 1").unwrap().root,
        vec![entry("a", int(1), 1, 1)]
    );
}

#[test]
fn basic_strings_decode_the_subset_escapes() {
    assert_eq!(
        value_of(r#"a = "q\" b\\ \b\t\n\f\r""#),
        string("q\" b\\ \u{8}\t\n\u{c}\r")
    );
}

#[test]
fn basic_strings_keep_raw_tabs_unicode_and_comment_signs() {
    assert_eq!(
        value_of("a = \"x\ty # é € 😀 \u{202e}\""),
        string("x\ty # é € 😀 \u{202e}")
    );
    assert_eq!(value_of("a = \"\""), string(""));
}

#[test]
fn integers_are_decimal_i64() {
    for (text, v) in [
        ("0", 0),
        ("-0", 0),
        ("+0", 0),
        ("+5", 5),
        ("42", 42),
        ("-17", -17),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(value_of(&format!("a = {text}")), int(v), "{text}");
    }
}

#[test]
fn floats_need_a_fraction_or_an_exponent() {
    for (text, v) in [
        ("1.0", 1.0),
        ("-0.5", -0.5),
        ("+3.25", 3.25),
        ("0.1", 0.1),
        ("1e5", 1e5),
        ("1E-5", 1e-5),
        ("1.5e+3", 1500.0),
        ("1e05", 1e5),
        ("6.02e23", 6.02e23),
        ("5e-324", 5e-324),
        ("1.7976931348623157e308", f64::MAX),
    ] {
        assert_eq!(value_of(&format!("a = {text}")), float(v), "{text}");
    }
    let Value::Scalar(Scalar::Float(z)) = value_of("a = -0.0") else {
        panic!("not a float")
    };
    assert!(z == 0.0 && z.is_sign_negative());
}

#[test]
fn booleans_are_lowercase_words() {
    assert_eq!(value_of("a = true"), boolean(true));
    assert_eq!(value_of("a = false"), boolean(false));
}

#[test]
fn arrays_hold_one_scalar_type() {
    let s = |v: &str| Scalar::String(v.into());
    assert_eq!(value_of("a = []"), Value::Array(vec![]));
    assert_eq!(value_of("a = [ ]"), Value::Array(vec![]));
    assert_eq!(
        value_of("a = [1, 2, 3]"),
        Value::Array(vec![
            Scalar::Integer(1),
            Scalar::Integer(2),
            Scalar::Integer(3)
        ])
    );
    assert_eq!(
        value_of("a = [1.5,2e0]"),
        Value::Array(vec![Scalar::Float(1.5), Scalar::Float(2.0)])
    );
    assert_eq!(
        value_of("a = [true,false,]"),
        Value::Array(vec![Scalar::Boolean(true), Scalar::Boolean(false)])
    );
    assert_eq!(
        value_of(r#"a = ["x", "y,]"]"#),
        Value::Array(vec![s("x"), s("y,]")])
    );
}

#[test]
fn arrays_may_span_lines_with_comments() {
    let doc = parse("a = [ # first\n  \"x\", # one\n\n  \"y\",\r\n  # last\n]\nb = 1\n").unwrap();
    assert_eq!(
        doc.root[0].value,
        Value::Array(vec![Scalar::String("x".into()), Scalar::String("y".into())])
    );
    assert_eq!(doc.root[1], entry("b", int(1), 7, 1));
}

#[test]
fn limits_are_inclusive() {
    let key = "k".repeat(MAX_KEY_BYTES);
    assert_eq!(parse(&format!("{key} = 1")).unwrap().root[0].key, key);
    let long = "s".repeat(MAX_STRING_BYTES);
    assert_eq!(value_of(&format!("a = \"{long}\"")), string(&long));
    let items = vec!["1"; MAX_ARRAY_LEN].join(",");
    let Value::Array(a) = value_of(&format!("a = [{items}]")) else {
        panic!("not an array")
    };
    assert_eq!(a.len(), MAX_ARRAY_LEN);
    let tables: String = (0..MAX_TABLES).map(|i| format!("[t{i}]\n")).collect();
    assert_eq!(parse(&tables).unwrap().tables.len(), MAX_TABLES);
    let keys: String = (0..MAX_KEYS_PER_TABLE)
        .map(|i| format!("k{i} = 1\n"))
        .collect();
    assert_eq!(parse(&keys).unwrap().root.len(), MAX_KEYS_PER_TABLE);
    let mut big = "a = 1\n".to_owned();
    big.push_str(&"#".repeat(MAX_INPUT_BYTES - big.len()));
    assert!(parse(&big).is_ok());
}

// ---------------------------------------------------------------------------------------------------------------
// Rejections: kind and position.

#[test]
fn constructs_outside_the_subset_are_rejected_where_they_start() {
    use Construct::*;
    let cases: &[(&str, u32, u32, Construct)] = &[
        ("a.b = 1", 1, 2, DottedKey),
        ("a . b = 1", 1, 3, DottedKey),
        ("[a.b]", 1, 3, DottedKey),
        ("\"a\" = 1", 1, 1, QuotedKey),
        ("'a' = 1", 1, 1, QuotedKey),
        ("[\"a\"]", 1, 2, QuotedKey),
        ("[[a]]", 1, 1, ArrayOfTables),
        ("a = {b = 1}", 1, 5, InlineTable),
        ("a = [[1]]", 1, 6, NestedArray),
        ("a = [1, [2]]", 1, 9, NestedArray),
        ("a = [{}]", 1, 6, InlineTable),
        ("a = 'x'", 1, 5, LiteralString),
        ("a = \"\"\"x\"\"\"", 1, 5, MultiLineString),
        ("a = '''x'''", 1, 5, MultiLineString),
        ("a = \"\\u0041\"", 1, 6, UnicodeEscape),
        ("a = \"\\U00000041\"", 1, 6, UnicodeEscape),
        ("a = 1979-05-27", 1, 5, DateTime),
        ("a = 1979-05-27T07:32:00Z", 1, 5, DateTime),
        ("a = 1979-05-27 07:32:00", 1, 5, DateTime),
        ("a = 07:32:00", 1, 5, DateTime),
        ("a = inf", 1, 5, SpecialFloat),
        ("a = +inf", 1, 5, SpecialFloat),
        ("a = -nan", 1, 5, SpecialFloat),
        ("a = nan", 1, 5, SpecialFloat),
        ("a = 0x1F", 1, 5, RadixInteger),
        ("a = 0o17", 1, 5, RadixInteger),
        ("a = 0b11", 1, 5, RadixInteger),
        ("a = 1_000", 1, 5, Underscore),
        ("a = 1.0_1", 1, 5, Underscore),
    ];
    for &(text, line, column, construct) in cases {
        let e = rejects(text);
        assert_eq!(
            e,
            ParseError {
                pos: pos(line, column),
                kind: ParseErrorKind::Unsupported(construct)
            },
            "{text:?}"
        );
    }
}

#[test]
fn malformed_lines_are_rejected_with_line_and_column() {
    use ParseErrorKind::*;
    let cases: &[(&str, u32, u32, ParseErrorKind)] = &[
        ("= 1", 1, 1, ExpectedKey),
        ("[]", 1, 2, ExpectedKey),
        ("[a", 1, 3, ExpectedClosingBracket),
        ("[a b]", 1, 4, ExpectedClosingBracket),
        ("a 1", 1, 3, ExpectedEquals),
        ("a", 1, 2, ExpectedEquals),
        ("a =", 1, 4, ExpectedValue),
        ("a = # c", 1, 5, ExpectedValue),
        ("a = .5", 1, 5, ExpectedValue),
        ("a = 1 2", 1, 7, ExpectedEndOfLine),
        ("[a] b = 1", 1, 5, ExpectedEndOfLine),
        ("a = \"x\" y", 1, 9, ExpectedEndOfLine),
        ("a = \"abc", 1, 5, UnterminatedString),
        ("a = \"ab\ncd\"", 1, 5, UnterminatedString),
        ("a = \"ab\r\ncd\"", 1, 5, UnterminatedString),
        ("a = \"\\e\"", 1, 6, InvalidEscape(Some('e'))),
        ("a = \"\\x41\"", 1, 6, InvalidEscape(Some('x'))),
        ("a = \"\\ \"", 1, 6, InvalidEscape(Some(' '))),
        ("a = \"x\\\ny\"", 1, 7, InvalidEscape(None)),
        ("a = \"x\\", 1, 7, InvalidEscape(None)),
        (
            "a = 01",
            1,
            5,
            InvalidNumber("leading zeros are not allowed"),
        ),
        (
            "a = -00.5",
            1,
            5,
            InvalidNumber("leading zeros are not allowed"),
        ),
        ("a = 1.", 1, 5, InvalidNumber("expected a digit after '.'")),
        (
            "a = 1.e5",
            1,
            5,
            InvalidNumber("expected a digit after '.'"),
        ),
        (
            "a = 1e",
            1,
            5,
            InvalidNumber("expected a digit in the exponent"),
        ),
        (
            "a = 1e+",
            1,
            5,
            InvalidNumber("expected a digit in the exponent"),
        ),
        ("a = 1.5.2", 1, 5, InvalidNumber("unexpected character")),
        ("a = 1x", 1, 5, InvalidNumber("unexpected character")),
        ("a = 12-3", 1, 5, InvalidNumber("unexpected character")),
        ("a = -", 1, 5, InvalidNumber("expected a digit")),
        ("a = +", 1, 5, InvalidNumber("expected a digit")),
        ("a = 9223372036854775808", 1, 5, IntegerOutOfRange),
        ("a = -9223372036854775809", 1, 5, IntegerOutOfRange),
        ("a = 1e400", 1, 5, FloatOutOfRange),
        ("a = -1e400", 1, 5, FloatOutOfRange),
        ("a = True", 1, 5, InvalidLiteral),
        ("a = auto", 1, 5, InvalidLiteral),
        ("a = truex", 1, 5, InvalidLiteral),
        ("a = [1, 2.0]", 1, 9, MixedArray),
        ("a = [\"x\", 1]", 1, 11, MixedArray),
        ("a = [1 2]", 1, 8, ExpectedCommaOrBracket),
        ("a = [1,", 1, 5, UnterminatedArray),
        ("a = [\n1,\n2\n", 1, 5, UnterminatedArray),
        ("a = [,]", 1, 6, ExpectedValue),
        ("a = [1,,2]", 1, 8, ExpectedValue),
        ("a = 1\n\u{feff}b = 2", 2, 1, ExpectedKey),
    ];
    for (text, line, column, kind) in cases {
        let e = rejects(text);
        assert_eq!(
            e,
            ParseError {
                pos: pos(*line, *column),
                kind: kind.clone()
            },
            "{text:?}"
        );
    }
}

#[test]
fn duplicates_are_rejected_at_the_second_definition() {
    let e = rejects("a = 1\nb = 2\na = 3");
    assert_eq!(
        e,
        ParseError {
            pos: pos(3, 1),
            kind: ParseErrorKind::DuplicateKey("a".into())
        }
    );
    let e = rejects("[t]\na = 1\n  a = 1");
    assert_eq!(
        e,
        ParseError {
            pos: pos(3, 3),
            kind: ParseErrorKind::DuplicateKey("a".into())
        }
    );
    let e = rejects("[t]\n[u]\n[t]");
    assert_eq!(
        e,
        ParseError {
            pos: pos(3, 1),
            kind: ParseErrorKind::DuplicateTable("t".into())
        }
    );
    let e = rejects("t = 1\n[t]");
    assert_eq!(
        e,
        ParseError {
            pos: pos(2, 1),
            kind: ParseErrorKind::TableNameIsKey("t".into())
        }
    );
}

#[test]
fn same_key_in_different_tables_is_allowed() {
    let doc = parse("a = 1\n[t]\na = 2\n[u]\na = 3").unwrap();
    assert_eq!(doc.tables.len(), 2);
}

#[test]
fn control_characters_are_rejected_everywhere() {
    let cases: &[(&str, u32, u32, u32)] = &[
        ("a = \"\u{1}\"", 1, 6, 0x01),
        ("a = 1\rb = 2", 1, 6, 0x0d),
        ("a = 1\r", 1, 6, 0x0d),
        ("# \u{7f}", 1, 3, 0x7f),
        ("a = 1 # \u{0}", 1, 9, 0x00),
        ("\n\n  \u{1b}", 3, 3, 0x1b),
        ("a = [1,\u{b}2]", 1, 8, 0x0b),
    ];
    for &(text, line, column, code) in cases {
        let e = rejects(text);
        assert_eq!(
            e,
            ParseError {
                pos: pos(line, column),
                kind: ParseErrorKind::ControlCharacter(code)
            },
            "{text:?}"
        );
    }
}

#[test]
fn columns_count_characters_and_tabs_count_as_one() {
    let e = rejects("a = \"é\\u0041\"");
    assert_eq!(e.pos, pos(1, 7));
    let e = rejects("\ta\t=\t1\t2");
    assert_eq!(e.pos, pos(1, 8));
}

#[test]
fn invalid_utf8_is_reported_where_it_starts() {
    let e = parse_bytes(b"a = 1\n\xff").unwrap_err();
    assert_eq!(
        e,
        ParseError {
            pos: pos(2, 1),
            kind: ParseErrorKind::InvalidUtf8
        }
    );
    let e = parse_bytes(b"a = \"\xc3\"").unwrap_err();
    assert_eq!(
        e,
        ParseError {
            pos: pos(1, 6),
            kind: ParseErrorKind::InvalidUtf8
        }
    );
    assert_eq!(
        parse_bytes("a = \"é\"".as_bytes()).unwrap().root[0].value,
        string("é")
    );
}

#[test]
fn limits_reject_one_more() {
    use ParseErrorKind::LimitExceeded;
    let e = rejects(&format!("{} = 1", "k".repeat(MAX_KEY_BYTES + 1)));
    assert_eq!(
        e,
        ParseError {
            pos: pos(1, 1),
            kind: LimitExceeded(Limit::KeyLength)
        }
    );
    let e = rejects(&format!("a = \"{}\"", "s".repeat(MAX_STRING_BYTES + 1)));
    assert_eq!(
        e,
        ParseError {
            pos: pos(1, 5),
            kind: LimitExceeded(Limit::StringLength)
        }
    );
    let e = rejects(&format!("a = [{}]", vec!["1"; MAX_ARRAY_LEN + 1].join(",")));
    assert_eq!(e.kind, LimitExceeded(Limit::ArrayLength));
    let tables: String = (0..=MAX_TABLES).map(|i| format!("[t{i}]\n")).collect();
    let e = rejects(&tables);
    assert_eq!(
        e,
        ParseError {
            pos: pos(65, 1),
            kind: LimitExceeded(Limit::Tables)
        }
    );
    let keys: String = (0..=MAX_KEYS_PER_TABLE)
        .map(|i| format!("k{i} = 1\n"))
        .collect();
    let e = rejects(&keys);
    assert_eq!(
        e,
        ParseError {
            pos: pos(257, 1),
            kind: LimitExceeded(Limit::KeysPerTable)
        }
    );
    let big = "#".repeat(MAX_INPUT_BYTES + 1);
    assert_eq!(rejects(&big).kind, ParseErrorKind::InputTooLarge);
    assert_eq!(
        parse_bytes(big.as_bytes()).unwrap_err().kind,
        ParseErrorKind::InputTooLarge
    );
}

#[test]
fn errors_display_position_and_reason() {
    assert_eq!(
        rejects("a.b = 1").to_string(),
        "line 1, column 2: dotted keys are not supported"
    );
    assert_eq!(
        rejects("a = 1\na = 2").to_string(),
        "line 2, column 1: key `a` is defined twice"
    );
    assert_eq!(
        rejects("a = \"\u{7}\"").to_string(),
        "line 1, column 6: control character U+0007 is not allowed"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Hand-checked expected outputs. Each input was read against the TOML 1.0.0 specification by hand; the expected
// documents are what any conforming TOML parser yields (keys, types, values). They stand in for the planned
// differential test against the `toml` crate until that dev-dependency is certified.

#[test]
fn hand_checked_config_like_document() {
    let text = "\
# Perfy configuration
config_version = 1

[storage]
data_dir = \"D:\\\\Perfy\\\\data\"   # escaped backslashes
stage_interval_s = 5

[vendors]
rmsdk = \"auto\"
adlx = \"off\"
";
    let expected = Document {
        root: vec![entry("config_version", int(1), 2, 1)],
        tables: vec![
            Table {
                name: "storage".into(),
                pos: pos(4, 1),
                entries: vec![
                    entry("data_dir", string("D:\\Perfy\\data"), 5, 1),
                    entry("stage_interval_s", int(5), 6, 1),
                ],
            },
            Table {
                name: "vendors".into(),
                pos: pos(8, 1),
                entries: vec![
                    entry("rmsdk", string("auto"), 9, 1),
                    entry("adlx", string("off"), 10, 1),
                ],
            },
        ],
    };
    assert_eq!(parse(text).unwrap(), expected);
}

#[test]
fn hand_checked_scalars() {
    let text = "s = \"tab\\there \\\"quoted\\\" # not a comment\"\ni = -42\nf = 2.5e-3\nb = false\nz = +0\n";
    let doc = parse(text).unwrap();
    let values: Vec<Value> = doc.root.into_iter().map(|e| e.value).collect();
    assert_eq!(
        values,
        vec![
            string("tab\there \"quoted\" # not a comment"),
            int(-42),
            float(0.0025),
            boolean(false),
            int(0)
        ]
    );
}

#[test]
fn hand_checked_multiline_array() {
    let text = "names = [\n  \"cargo\",  # build tools\n  \"rustc\",\n]\n";
    let doc = parse(text).unwrap();
    assert_eq!(
        doc.root,
        vec![entry(
            "names",
            Value::Array(vec![
                Scalar::String("cargo".into()),
                Scalar::String("rustc".into())
            ]),
            1,
            1
        )]
    );
}

#[test]
fn canonical_output_is_stable() {
    let doc = parse("b=[1,2,]\n a = \"x\\ty\"\n[t]\nf = 1e16\ng=-0.0\n[u]\n").unwrap();
    assert_eq!(
        doc.to_toml().unwrap(),
        "b = [1, 2]\na = \"x\\ty\"\n\n[t]\nf = 1e16\ng = -0.0\n\n[u]\n"
    );
}

#[test]
fn serializer_refuses_documents_outside_the_subset() {
    let doc = |root: Vec<Entry>| Document {
        root,
        tables: vec![],
    };
    let bad = [
        doc(vec![entry("a.b", int(1), 0, 0)]),
        doc(vec![entry("", int(1), 0, 0)]),
        doc(vec![entry("a", int(1), 0, 0), entry("a", int(2), 0, 0)]),
        doc(vec![entry("a", string("\u{1}"), 0, 0)]),
        doc(vec![entry("a", float(f64::NAN), 0, 0)]),
        doc(vec![entry("a", float(f64::INFINITY), 0, 0)]),
        doc(vec![entry(
            "a",
            Value::Array(vec![Scalar::Integer(1), Scalar::Float(1.0)]),
            0,
            0,
        )]),
        Document {
            root: vec![entry("t", int(1), 0, 0)],
            tables: vec![Table {
                name: "t".into(),
                pos: Pos::default(),
                entries: vec![],
            }],
        },
    ];
    for d in bad {
        assert!(d.to_toml().is_err(), "{d:?}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Generators.

const KEY_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";
const STRING_CHARS: &[char] = &[
    'a', 'b', 'z', 'A', '0', '9', ' ', '#', '=', '[', ']', '{', ',', '.', '\'', '"', '\\', '\t',
    '\n', '\r', '\u{8}', '\u{c}', 'é', '€', '😀', '\u{202e}', '\u{feff}', '\u{85}', '\u{a0}',
];

fn pick<'a, T>(rng: &mut Rng, items: &'a [T]) -> &'a T {
    &items[rng.below(items.len() as u64) as usize]
}

fn gen_key(rng: &mut Rng) -> String {
    let len = if rng.chance(0.02) {
        MAX_KEY_BYTES
    } else {
        1 + rng.below(8) as usize
    };
    (0..len)
        .map(|_| char::from(*pick(rng, KEY_CHARS)))
        .collect()
}

fn gen_string(rng: &mut Rng) -> String {
    let len = rng.below(16) as usize;
    (0..len).map(|_| *pick(rng, STRING_CHARS)).collect()
}

fn gen_float(rng: &mut Rng) -> f64 {
    match rng.below(4) {
        0 => *pick(
            rng,
            &[
                0.0,
                -0.0,
                1.0,
                -1.5,
                0.1,
                1e16,
                1e-7,
                1e300,
                5e-324,
                f64::MAX,
                f64::MIN,
                f64::MIN_POSITIVE,
            ],
        ),
        1 => (rng.unit_f64() - 0.5) * 1000.0,
        _ => loop {
            let v = f64::from_bits(rng.next_u64());
            if v.is_finite() {
                break v;
            }
        },
    }
}

fn gen_scalar(rng: &mut Rng, kind: u64) -> Scalar {
    match kind {
        0 => Scalar::String(gen_string(rng)),
        1 => Scalar::Integer(rng.edgy_i64()),
        2 => Scalar::Float(gen_float(rng)),
        _ => Scalar::Boolean(rng.chance(0.5)),
    }
}

fn gen_value(rng: &mut Rng) -> Value {
    let kind = rng.below(4);
    if rng.chance(0.25) {
        let len = rng.below(6) as usize;
        Value::Array((0..len).map(|_| gen_scalar(rng, kind)).collect())
    } else {
        Value::Scalar(gen_scalar(rng, kind))
    }
}

fn gen_entries(rng: &mut Rng, avoid: &[String]) -> Vec<Entry> {
    let count = rng.below(6) as usize;
    let mut entries: Vec<Entry> = Vec::new();
    while entries.len() < count {
        let key = gen_key(rng);
        if avoid.contains(&key) || entries.iter().any(|e| e.key == key) {
            continue;
        }
        entries.push(Entry {
            key,
            value: gen_value(rng),
            pos: Pos::default(),
        });
    }
    entries
}

fn gen_document(rng: &mut Rng) -> Document {
    let root = gen_entries(rng, &[]);
    let mut used: Vec<String> = root.iter().map(|e| e.key.clone()).collect();
    let mut tables = Vec::new();
    for _ in 0..rng.below(4) {
        let name = gen_key(rng);
        if used.contains(&name) {
            continue;
        }
        used.push(name.clone());
        tables.push(Table {
            name,
            pos: Pos::default(),
            entries: gen_entries(rng, &[]),
        });
    }
    Document { root, tables }
}

fn noise_ws(rng: &mut Rng) -> &'static str {
    pick(rng, &["", "", " ", "  ", "\t", " \t "])
}

fn noise_comment(rng: &mut Rng) -> String {
    if rng.chance(0.3) {
        let body: String = (0..rng.below(8))
            .map(|_| *pick(rng, &['#', '"', 'x', 'é', '\t', '[', '=', ' ']))
            .collect();
        format!("{}#{body}", noise_ws(rng))
    } else {
        String::new()
    }
}

fn noisy_scalar(rng: &mut Rng, scalar: &Scalar, out: &mut String) {
    match scalar {
        Scalar::String(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\u{8}' => out.push_str("\\b"),
                    '\u{c}' => out.push_str("\\f"),
                    '\t' if rng.chance(0.5) => out.push_str("\\t"),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Scalar::Integer(i) if *i >= 0 && rng.chance(0.3) => out.push_str(&format!("+{i}")),
        Scalar::Float(f) if rng.chance(0.3) => out.push_str(&format!("{f:?}").replace('e', "E")),
        other => write_scalar(out, other).unwrap(),
    }
}

/// Writes `doc` with random whitespace, comments, blank lines, line ends, signs and array layout.
fn render_noisy(rng: &mut Rng, doc: &Document) -> String {
    let nl = if rng.chance(0.5) { "\r\n" } else { "\n" };
    let mut out = String::new();
    if rng.chance(0.1) {
        out.push('\u{feff}');
    }
    let blank = |rng: &mut Rng, out: &mut String| {
        while rng.chance(0.2) {
            out.push_str(noise_ws(rng));
            out.push_str(&noise_comment(rng));
            out.push_str(nl);
        }
    };
    let entries = |rng: &mut Rng, out: &mut String, entries: &[Entry]| {
        for e in entries {
            blank(rng, out);
            out.push_str(noise_ws(rng));
            out.push_str(&e.key);
            out.push_str(noise_ws(rng));
            out.push('=');
            out.push_str(noise_ws(rng));
            match &e.value {
                Value::Scalar(s) => noisy_scalar(rng, s, out),
                Value::Array(items) => {
                    let multi = rng.chance(0.4);
                    let sep = |rng: &mut Rng, out: &mut String| {
                        out.push_str(noise_ws(rng));
                        if multi {
                            out.push_str(&noise_comment(rng));
                            out.push_str(nl);
                            out.push_str(noise_ws(rng));
                        }
                    };
                    out.push('[');
                    for (i, item) in items.iter().enumerate() {
                        sep(rng, out);
                        noisy_scalar(rng, item, out);
                        sep(rng, out);
                        if i + 1 < items.len() || rng.chance(0.3) {
                            out.push(',');
                        }
                    }
                    sep(rng, out);
                    out.push(']');
                }
            }
            out.push_str(noise_ws(rng));
            out.push_str(&noise_comment(rng));
            out.push_str(nl);
        }
    };
    entries(rng, &mut out, &doc.root);
    for t in &doc.tables {
        blank(rng, &mut out);
        out.push_str(noise_ws(rng));
        out.push('[');
        out.push_str(noise_ws(rng));
        out.push_str(&t.name);
        out.push_str(noise_ws(rng));
        out.push(']');
        out.push_str(&noise_comment(rng));
        out.push_str(nl);
        entries(rng, &mut out, &t.entries);
    }
    blank(rng, &mut out);
    if rng.chance(0.3) {
        // No line end after the last line.
        while out.ends_with('\n') {
            out.pop();
            if out.ends_with('\r') {
                out.pop();
            }
        }
    }
    out
}

const PIECES: &[&[u8]] = &[
    b"[",
    b"]",
    b"[[",
    b"=",
    b" ",
    b"\t",
    b"\n",
    b"\r\n",
    b"\r",
    b"#",
    b"\"",
    b"'",
    b"\\",
    b"\\u",
    b"\\n",
    b"a",
    b"key",
    b".",
    b",",
    b"{",
    b"}",
    b"1",
    b"-",
    b"+",
    b"0x",
    b"_",
    b"e",
    b"E",
    b"1.5",
    b"true",
    b"false",
    b"inf",
    b"nan",
    b"1979-05-27",
    b":",
    "é".as_bytes(),
    "\u{feff}".as_bytes(),
    b"\x00",
    b"\x7f",
    b"\xff",
    b"\xc3",
    b"9223372036854775808",
];

fn gen_arbitrary(rng: &mut Rng) -> Vec<u8> {
    match rng.below(3) {
        0 => {
            let len = rng.below(64) as usize;
            rng.bytes(len)
        }
        1 => (0..rng.below(40))
            .flat_map(|_| pick(rng, PIECES).to_vec())
            .collect(),
        _ => {
            let doc = gen_document(rng);
            let mut bytes = render_noisy(rng, &doc).into_bytes();
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(bytes.len() as u64 + 1) as usize;
                match rng.below(4) {
                    0 => {
                        let end = (at + rng.below(8) as usize).min(bytes.len());
                        bytes.drain(at..end).for_each(drop);
                    }
                    1 => {
                        let piece = pick(rng, PIECES);
                        bytes.splice(at..at, piece.iter().copied()).for_each(drop);
                    }
                    2 if at < bytes.len() => bytes[at] = rng.next_u64() as u8,
                    _ => bytes.truncate(at),
                }
            }
            bytes
        }
    }
}

/// Accepted input re-serializes canonically and parses back to the same content; rejected input reports a position
/// inside the input. Returns whether the input was accepted.
fn arbitrary_property(input: &[u8]) -> Result<bool, String> {
    match parse_bytes(input) {
        Ok(doc) => {
            let text = doc
                .to_toml()
                .map_err(|e| format!("{e} for accepted {input:?}"))?;
            let again =
                parse(&text).map_err(|e| format!("{e} re-parsing {text:?} from {input:?}"))?;
            if !same_content(&doc, &again) {
                return Err(format!("{input:?} -> {text:?} changed content"));
            }
            Ok(true)
        }
        Err(e) => {
            let lines = input.iter().filter(|&&b| b == b'\n').count() as u32 + 1;
            if e.pos.line == 0 || e.pos.column == 0 || e.pos.line > lines {
                return Err(format!("position {:?} outside {input:?} ({e})", e.pos));
            }
            Ok(false)
        }
    }
}

/// Runs the arbitrary-input property and checks that the generator reaches both outcomes often enough for the
/// property to mean something, on a whole campaign (BC-3412: one replayed case is accepted or rejected).
fn arbitrary_campaign(name: &str, cases: u64) {
    let (mut accepted, mut total) = (0u64, 0u64);
    check(name, cases, |rng, _| {
        total += 1;
        accepted += u64::from(arbitrary_property(&gen_arbitrary(rng))?);
        Ok(())
    });
    if perfy_testkit::prop::whole_campaigns() {
        assert!(
            accepted * 20 >= total,
            "only {accepted} of {total} inputs accepted"
        );
        assert!(
            (total - accepted) * 20 >= total,
            "only {} of {total} inputs rejected",
            total - accepted
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Properties.

#[test]
fn canonical_round_trip() {
    check("toml-round-trip", 20_000, |rng, _| {
        let doc = gen_document(rng);
        let text = doc.to_toml().map_err(|e| format!("{e} for {doc:?}"))?;
        let back = parse(&text).map_err(|e| format!("{e} for {text:?}"))?;
        if !same_content(&doc, &back) {
            return Err(format!("{text:?} parsed to {back:?}"));
        }
        let again = back.to_toml().map_err(|e| e.to_string())?;
        if again != text {
            return Err(format!(
                "canonical form not stable: {text:?} then {again:?}"
            ));
        }
        Ok(())
    });
}

#[test]
fn formatting_noise_does_not_change_content() {
    check("toml-formatting-noise", 20_000, |rng, _| {
        let doc = gen_document(rng);
        let text = render_noisy(rng, &doc);
        let back = parse(&text).map_err(|e| format!("{e} for {text:?}"))?;
        if !same_content(&doc, &back) {
            return Err(format!("{text:?} parsed to {back:?}, expected {doc:?}"));
        }
        Ok(())
    });
}

#[test]
fn arbitrary_input_never_panics_and_accepted_input_round_trips() {
    arbitrary_campaign("toml-arbitrary-input", 100_000);
}

/// Slow tier: at least 10^6 cases (conventions.md §2.4), scaled further by `PERFY_TEST_CASES_SCALE`.
#[test]
fn slow_arbitrary_input_campaign() {
    arbitrary_campaign("toml-arbitrary-input-slow", 1_000_000);
}
