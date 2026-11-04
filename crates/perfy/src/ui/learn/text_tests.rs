use super::*;

const HEADER: &str = "+++\nid = 1.3\ntitle = Two kinds of core complex\nmodule = 1\n\
applies = cpu.vendor = \"AuthenticAMD\"\nlinks = D5, GAME.cpu1t\nsources = measured, general\n+++\n";

fn lesson(body: &str) -> Result<Lesson, ParseError> {
    parse(&format!("{HEADER}{body}"))
}

#[test]
fn a_lesson_has_its_header_and_its_blocks() {
    let l = lesson(
        "First line\nsecond line {fact:cpu.name}.\n\n- an item\n  continued\n- {count:gpu.*.device} GPUs\n\n\
         ## Heading {ccd_count}\n\n[if cpu.smt = \"yes\"]\n## Inside\nThen.\n[else]\nElse.\n[end]\n---more---\n\
         [if has(bios.version)]\nMore {vcache_l3}.\n[end]\nLast.\n",
    )
    .expect("parses");
    assert_eq!(l.id, "1.3");
    assert_eq!((l.module, l.number), (1, 3));
    assert_eq!(l.links, ["D5", "GAME.cpu1t"]);
    assert_eq!(l.sources, [Basis::Measured, Basis::General]);
    assert!(l.support.is_empty());
    assert_eq!(l.essentials.len(), 5, "{:?}", l.essentials);
    assert_eq!(
        l.essentials[0],
        Block::Paragraph(Text(vec![
            Piece::Words("First line second line ".to_owned()),
            Piece::Slot(Slot::Fact("cpu.name".to_owned())),
            Piece::Words(".".to_owned()),
        ]))
    );
    assert_eq!(
        l.essentials[1],
        Block::Item(Text(vec![Piece::Words("an item continued".to_owned())]))
    );
    assert!(matches!(&l.essentials[4], Block::If { then, otherwise, .. }
        if then.len() == 2 && otherwise.len() == 1));
    assert_eq!(l.more.len(), 2);
    assert_eq!(l.all_texts().len(), 9);
}

#[test]
fn a_block_may_hold_a_general_branch() {
    let l = lesson("[if always]\nA.\n[else]\nB.\n[general]\n## G\nC.\n[end]\n[if always]\nD.\n[general]\nE.\n[end]\n[if always]\nF.\n[end]\n")
        .expect("parses");
    let generals: Vec<Option<usize>> = l
        .essentials
        .iter()
        .map(|b| match b {
            Block::If {
                general, otherwise, ..
            } => general.as_ref().map(|g| g.len() * 10 + otherwise.len()),
            _ => None,
        })
        .collect();
    assert_eq!(generals, [Some(21), Some(10), None]);
    assert_eq!(l.all_texts().len(), 7);
}

#[test]
fn line_endings_may_be_crlf() {
    let text = format!("{HEADER}Text.\n").replace('\n', "\r\n");
    assert_eq!(parse(&text).expect("parses").essentials.len(), 1);
}

#[test]
fn malformed_bodies_are_errors_with_their_line() {
    for (body, line) in [
        ("**bold**\n", 9),
        ("A `code` word.\n", 9),
        ("A [link](x).\n", 9),
        ("<b>html</b>\n", 9),
        ("> quote\n", 9),
        ("| a | b |\n", 9),
        ("# Title\n", 9),
        ("### Small\n", 9),
        ("1. first\n", 9),
        ("-item\n", 9),
        ("Text {unclosed\n", 9),
        ("Text {Bad}\n", 9),
        ("Text {fact:Bad.key}\n", 9),
        ("Text {count:gpu.**.x}\n", 9),
        ("Text } alone\n", 9),
        ("snake_case word\n", 9),
        ("[if cpu.smt = \"yes\"]\n[if always]\n[end]\n[end]\n", 10),
        ("[if cpu.smt = \"yes\"]\nText.\n", 9),
        ("[else]\n", 9),
        ("[end]\n", 9),
        ("[if bad bad]\n[end]\n", 9),
        ("[if always]\n---more---\n[end]\n", 10),
        ("---more---\n---more---\n", 10),
        ("[if always]\n[else]\n[else]\n[end]\n", 11),
        ("## \n", 9),
        ("+++\n", 9),
        ("a\u{7}b\n", 9),
        ("[general]\n", 9),
        ("[if always]\n[general]\n[general]\n[end]\n", 11),
        ("[if always]\n[general]\n[else]\n[end]\n", 11),
        ("[if always]\n[general]\n[if always]\n[end]\n[end]\n", 11),
    ] {
        let e = lesson(body).expect_err(body);
        assert_eq!(e.line, line, "{body:?}: {e}");
    }
}

#[test]
fn malformed_headers_are_errors() {
    let ok =
        "+++\nid = 2.1\ntitle = T\nmodule = 2\napplies = always\nlinks =\nsources = general\n+++\n";
    assert!(parse(ok).is_ok());
    for (from, to) in [
        ("id = 2.1", "id = 2"),
        ("id = 2.1", "id = 2.0"),
        ("id = 2.1", "id = 02.1"),
        ("id = 2.1", "id = 12.1"),
        ("module = 2", "module = 3"),
        ("title = T", "title = A title."),
        ("title = T", &format!("title = {}", "x".repeat(61))),
        ("title = T", "title = {cpu_name}"),
        ("applies = always", "applies = cpu.vendor"),
        ("links =", "links = d5"),
        ("links =", "links = D5 x"),
        ("sources = general", "sources = rumour"),
        ("sources = general", "sources ="),
        ("links =\n", ""),
        ("+++\nid", "id"),
        ("links =", "links =\nlinks = D1"),
        ("links =", "links =\nsupport = gpu, fans"),
        ("links =", "links =\ncolour = red"),
        ("links =", "links\n"),
    ] {
        let text = ok.replacen(from, to, 1);
        assert!(parse(&text).is_err(), "{to:?} parses");
    }
    let unclosed = "+++\nid = 2.1\n";
    assert!(parse(unclosed).is_err());
}

#[test]
fn hostile_files_are_errors_not_panics() {
    assert!(parse("").is_err());
    assert!(parse(&"a".repeat(MAX_FILE + 1)).is_err());
    assert!(parse(&format!("{HEADER}{}\n", "a".repeat(MAX_LINE + 1))).is_err());
    assert!(parse(&format!("{HEADER}caf\u{e9}\n")).is_err());
    let many = "- x\n".repeat(MAX_BLOCKS + 1);
    assert!(parse(&format!("{HEADER}{many}")).is_err());
    let slots = "{a}".repeat(MAX_SLOTS + 1);
    assert!(parse(&format!("{HEADER}{slots}\n")).is_err());
    perfy_testkit::check("learn-text-hostile", 5_000, |rng, _| {
        let mut text = HEADER.to_owned();
        const PIECES: [&str; 14] = [
            "\n",
            "[if ",
            "]",
            "[else]\n",
            "[end]\n",
            "---more---\n",
            "## ",
            "- ",
            "{",
            "}",
            "fact:",
            "cpu.name",
            "text ",
            "+++\n",
        ];
        for _ in 0..rng.below(40) {
            text.push_str(PIECES[rng.below(PIECES.len() as u64) as usize]);
        }
        if rng.chance(0.2) {
            let cut = rng.below(text.len() as u64) as usize;
            text.truncate(cut);
        }
        let _ = parse(&text);
        Ok(())
    });
}
