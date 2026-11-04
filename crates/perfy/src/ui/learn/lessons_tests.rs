//! Every lesson of [`ALL`] (data-driven: a lesson added later is covered without a new test): it parses, its texts
//! pass the wording checks, it repeats no Advice title or action, its links name existing Advice rules, its slots
//! are known, its vendor names stand under a condition for that vendor, and its parts keep their sizes.

use super::*;
use crate::ui::learn::text::{Block, Lesson, Piece, Slot, Text};
use crate::ui::learn::{Catalogue, slots};
use std::path::{Path, PathBuf};

fn errors_text(c: &Catalogue) -> String {
    let lines: Vec<String> = c.errors.iter().map(|(p, e)| format!("{p}: {e}")).collect();
    lines.join("; ")
}

fn catalogue() -> Catalogue {
    let c = Catalogue::parse(ALL);
    assert!(
        c.errors.is_empty(),
        "lessons that do not parse: {}",
        errors_text(&c)
    );
    assert_eq!(c.lessons.len(), ALL.len());
    c
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The strings of the match arms of `fn <name>(self)` in a source file of the advice.
fn arms(file: &str, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(root().join(file)).expect("an advice source");
    let start = text
        .find(&format!("pub fn {name}(self)"))
        .unwrap_or_else(|| panic!("fn {name} in {file}"));
    let body = text.get(start..).expect("a body");
    let end = body
        .get(1..)
        .and_then(|b| b.find("\n    pub fn "))
        .map_or(body.len(), |e| e + 1);
    body.get(..end)
        .expect("a body")
        .split("=> \"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .map(str::to_owned)
        .collect()
}

/// Every Advice rule id: the day-0 rules and the telemetry rules.
fn rule_ids() -> Vec<String> {
    let mut ids: Vec<String> = perfy_analyze::advice::RuleId::ALL
        .iter()
        .map(|r| r.code().to_owned())
        .collect();
    ids.extend(arms("perfy-analyze/src/advice/workload_rules.rs", "id"));
    ids
}

/// Every Advice item title: the day-0 rules', the title of a processor without V-Cache, the telemetry rules'.
fn titles() -> Vec<String> {
    let mut t: Vec<String> = perfy_analyze::advice::RuleId::ALL
        .iter()
        .map(|r| r.title().to_owned())
        .collect();
    t.push(perfy_analyze::advice::rules::NO_VCACHE_TITLE.to_owned());
    t.extend(arms("perfy-analyze/src/advice/workload_rules.rs", "title"));
    t
}

/// The action clauses of every Advice golden: the numbered steps of the analysis goldens and the "action" values
/// of the window's Advice page golden.
fn action_clauses_of_goldens() -> Vec<String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("perfy-analyze/tests/golden"))
        .expect("the advice goldens")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    files.push(root().join("perfy/tests/golden/advice-page.txt"));
    let mut out = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).expect("a golden");
        for line in text.lines() {
            let mut l = line.trim();
            if let Some(at) = l.find(" action ")
                && let Some(colon) = l.get(at..).and_then(|r| r.find(": "))
            {
                l = l.get(at + colon + 2..).unwrap_or("");
            }
            let Some((n, step)) = l.split_once(". ") else {
                continue;
            };
            if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) {
                out.extend(action_clauses(step));
            }
        }
    }
    assert!(out.len() > 30, "the goldens hold actions: {}", out.len());
    out
}

/// The texts of a lesson to check, its slots written as a number.
fn texts(lesson: &Lesson) -> Vec<String> {
    let mut out = vec![lesson.title.clone()];
    out.extend(lesson.all_texts().iter().map(|t| t.with_slots_as("8")));
    out
}

#[test]
fn every_lesson_parses_and_has_a_file_of_its_id() {
    let c = catalogue();
    for file in ALL {
        assert!(
            file.text.len() <= crate::ui::learn::text::MAX_FILE,
            "{}",
            file.path
        );
    }
    for l in &c.lessons {
        let path = format!("m{}/l{}_{}.md", l.module, l.module, l.number);
        assert!(ALL.iter().any(|f| f.path == path), "{} is in {path}", l.id);
    }
}

#[test]
fn every_lesson_passes_the_wording_checks() {
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        for t in texts(l) {
            for p in problems(&t) {
                found.push(format!("{}: {p}: {t}", l.id));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn no_lesson_repeats_an_advice_title_or_action() {
    let titles = titles();
    let clauses = action_clauses_of_goldens();
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        for t in texts(l) {
            for o in overlaps(&t, &titles, &clauses) {
                found.push(format!("{}: {o}", l.id));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn every_link_names_an_advice_rule_and_every_slot_is_known() {
    let ids = rule_ids();
    assert!(ids.contains(&"GAME.cpu1t".to_owned()) && ids.contains(&"D14".to_owned()));
    for l in &catalogue().lessons {
        for link in &l.links {
            assert!(ids.contains(link), "{}: no Advice rule {link}", l.id);
        }
        for t in l.all_texts() {
            for s in t.slots() {
                if let Slot::Named(name) = s {
                    assert!(slots::known(name), "{}: no slot {name}", l.id);
                }
            }
        }
    }
}

/// Vendor names and the markers of their hardware in a condition (a CPU vendor string or a PCI vendor prefix).
const VENDORS: [(&[&str], &[&str]); 3] = [
    (
        &[
            "AMD",
            "Ryzen",
            "Radeon",
            "EXPO",
            "Adrenalin",
            "Smart Access Memory",
            "PPT",
            "TDC",
            "EDC",
            "Tctl",
            "V-Cache",
        ],
        &["AuthenticAMD", "1002:"],
    ),
    (
        &[
            "Intel",
            "Core Ultra",
            "XMP",
            "Thread Director",
            "PL1",
            "PL2",
            "XeSS",
            "Arc",
        ],
        &["GenuineIntel", "8086:"],
    ),
    (&["NVIDIA", "GeForce", "DLSS", "RTX"], &["10DE:"]),
];

fn names_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text.get(..at).and_then(|h| h.chars().next_back());
        let after = text.get(at + word.len()..).and_then(|t| t.chars().next());
        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
    })
}

fn check_vendors(id: &str, blocks: &[Block], markers: &[String], found: &mut Vec<String>) {
    for b in blocks {
        let text: Option<&Text> = match b {
            Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) => Some(t),
            Block::If {
                cond,
                then,
                otherwise,
                general,
            } => {
                let mut inner = markers.to_vec();
                inner.extend(cond.required_texts().into_iter().map(|(_, _, v)| v));
                check_vendors(id, then, &inner, found);
                check_vendors(id, otherwise, markers, found);
                check_general(id, general.as_deref().unwrap_or(&[]), markers, found);
                None
            }
        };
        let Some(text) = text else { continue };
        let words = text.with_slots_as("");
        for (names, marks) in VENDORS {
            for name in names {
                if names_word(&words, name) && !marks.iter().any(|m| markers.iter().any(|x| x == m))
                {
                    found.push(format!(
                        "{id}: \"{name}\" without a condition for its hardware"
                    ));
                }
            }
        }
    }
}

/// The vendors whose words `text` names.
fn vendors_named(text: &str) -> usize {
    VENDORS
        .iter()
        .filter(|(names, _)| names.iter().any(|n| names_word(text, n)))
        .count()
}

/// A `[general]` branch is read on any PC: a vendor word there needs the lesson's own condition for that vendor,
/// or a text that names two vendors or more, or a sentence that opens with "On" and names the vendor ("On AMD
/// processors ...").
fn check_general(id: &str, blocks: &[Block], markers: &[String], found: &mut Vec<String>) {
    for b in blocks {
        let (Block::Heading(t) | Block::Paragraph(t) | Block::Item(t)) = b else {
            found.push(format!(
                "{id}: a conditional block inside a [general] branch"
            ));
            continue;
        };
        let words = t.with_slots_as("");
        let several = vendors_named(&words) >= 2;
        for (names, marks) in VENDORS {
            for name in names {
                if !names_word(&words, name) || several {
                    continue;
                }
                let lesson = marks.iter().any(|m| markers.iter().any(|x| x == m));
                let on = words
                    .split(". ")
                    .any(|s| s.trim_start().starts_with("On ") && names_word(s, name));
                if !lesson && !on {
                    found.push(format!(
                        "{id}: \"{name}\" in a [general] branch read on any PC"
                    ));
                }
            }
        }
    }
}

#[test]
fn vendor_names_stand_under_a_condition_for_that_vendor() {
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        let markers: Vec<String> = l
            .applies
            .required_texts()
            .into_iter()
            .map(|(_, _, v)| v)
            .collect();
        check_vendors(&l.id, &l.essentials, &markers, &mut found);
        check_vendors(&l.id, &l.more, &markers, &mut found);
        let title = Block::Heading(Text(vec![Piece::Words(l.title.clone())]));
        check_vendors(&l.id, &[title], &markers, &mut found);
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn every_lesson_keeps_its_parts_short() {
    let count = |blocks: &[Block]| -> usize {
        // The longer branch of a block counts, and of consecutive blocks (vendor variants) the longest one.
        fn walk(blocks: &[Block], n: &mut usize) {
            let mut run = 0;
            for b in blocks {
                match b {
                    Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) => {
                        *n += run + t.with_slots_as("8").split_whitespace().count();
                        run = 0;
                    }
                    Block::If {
                        then, otherwise, ..
                    } => {
                        let (mut a, mut b) = (0, 0);
                        walk(then, &mut a);
                        walk(otherwise, &mut b);
                        run = run.max(a.max(b));
                    }
                }
            }
            *n += run;
        }
        let mut n = 0;
        walk(blocks, &mut n);
        n
    };
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        let (e, m) = (count(&l.essentials), count(&l.more));
        // FORMAT: essentials about 80 to 160 words, More detail at most about 250; the bounds leave a margin.
        if !(40..=220).contains(&e) {
            found.push(format!("{}: {e} words of essentials", l.id));
        }
        if m > 320 {
            found.push(format!("{}: {m} words of More detail", l.id));
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// The texts of the `[general]` branches of a lesson.
fn general_texts(lesson: &Lesson) -> Vec<String> {
    lesson
        .all_blocks()
        .into_iter()
        .filter_map(|b| match b {
            Block::If {
                general: Some(g), ..
            } => Some(g),
            _ => None,
        })
        .flatten()
        .filter_map(|b| match b {
            Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) => Some(t.with_slots_as("8")),
            Block::If { .. } => None,
        })
        .collect()
}

/// The general form is read on any PC (DEC-157): no `[general]` branch speaks of "your" PC or holds a slot.
#[test]
fn general_branches_speak_of_any_pc() {
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        for t in general_texts(l) {
            if t.split(|c: char| !c.is_alphanumeric())
                .any(|w| w.eq_ignore_ascii_case("your") || w.eq_ignore_ascii_case("yours"))
            {
                found.push(format!("{}: {t}", l.id));
            }
        }
        for b in l.all_blocks() {
            if let Block::If {
                general: Some(g), ..
            } = b
            {
                for b in g {
                    if let Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) = b
                        && t.slots().next().is_some()
                    {
                        found.push(format!("{}: a slot in a [general] branch", l.id));
                    }
                }
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// "Why?" routing (DEC-157): each Advice rule id is linked from one lesson at most.
#[test]
fn each_advice_rule_is_linked_from_one_lesson_at_most() {
    let mut seen: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        for link in &l.links {
            if let Some(first) = seen.insert(link, &l.id) {
                found.push(format!("{link}: {first} and {}", l.id));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// The pages are named Measurements and Bottlenecks since N25; no lesson names them by their old names.
#[test]
fn no_lesson_names_a_page_by_its_old_name() {
    let mut found = Vec::new();
    for l in &catalogue().lessons {
        for t in texts(l) {
            for old in ["Timeline", "History"] {
                if names_word(&t, old) {
                    found.push(format!("{}: {old}: {t}", l.id));
                }
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn the_checks_find_instructions_and_verdicts() {
    for bad in [
        "Enable the profile in the BIOS.",
        "The cache is large. Disable SMT for games.",
        "Your processor runs below its rating.",
        "You should update the driver.",
        "We recommend a faster drive.",
        "The memory speed is too low.",
        "The game is limited by the processor.",
        "Your PC was limited by its drive.",
        "Set the memory to 6000 MT/s.",
        "The board sets a limit of 200 W, so set it to 150 W.",
        "- Install the driver",
        "Two things: turn off the overlay.",
        "Perfy reads gpu.0.kind here.",
        "Advice D5 checks this.",
    ] {
        assert!(!problems(bad).is_empty(), "{bad}");
    }
    for good in [
        "A core runs one thread at a time.",
        "The \"Limited by\" line names that part.",
        "A program limited by memory waits on every thread.",
        "Flash memory wears with writing.",
        "Your processor has two CCDs; CCD 0 has 96\u{a0}MiB of L3.",
        "The settings of the BIOS hold the memory profile.",
    ] {
        assert_eq!(problems(good), Vec::<String>::new(), "{good}");
    }
}

#[test]
fn the_overlap_check_finds_titles_and_actions() {
    let titles = vec![
        "Main thread limits the game".to_owned(),
        "GPU-bound".to_owned(),
    ];
    let clauses =
        action_clauses("Enable the EXPO profile in the BIOS. The first boot may train memory.");
    assert_eq!(
        clauses,
        [
            "enable the expo profile in the bios",
            "the first boot may train memory"
        ]
    );
    assert!(
        !overlaps(
            "When the main thread limits the game, frames wait.",
            &titles,
            &clauses
        )
        .is_empty()
    );
    assert!(!overlaps("GPU-bound", &titles, &clauses).is_empty());
    assert!(overlaps("GPU-bound and CPU-bound", &titles, &clauses).is_empty());
    assert!(
        !overlaps(
            "People enable the EXPO profile in the BIOS often.",
            &titles,
            &clauses
        )
        .is_empty()
    );
}
