use super::*;
use crate::ui::format::NumberStyle;
use std::collections::BTreeMap;

fn profile() -> FormatProfile {
    FormatProfile::with_style(NumberStyle::Point, crate::ui::tz::TimeZone::utc())
}

fn facts(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn file(path: &'static str, text: &'static str) -> lessons::File {
    lessons::File { path, text }
}

const A: &str = "+++\nid = 1.2\ntitle = AMD only\nmodule = 1\napplies = cpu.vendor = \"AuthenticAMD\"\n\
links = D14\nsources = general\n+++\nText of the AMD lesson.\n";
const B: &str = "+++\nid = 0.1\ntitle = Always\nmodule = 0\napplies = always\nlinks =\nsources = general\n+++\n\
Text.\n\n## Empty section\n\n[if cpu.smt = \"yes\"]\nTwo threads.\n[else]\nOne thread.\n[end]\n\n\
## Slot section\n\nThe CPU is {cpu_name}.\n";
const C: &str = "+++\nid = 1.1\ntitle = Linked\nmodule = 1\napplies = always\nlinks = GAME.cpu1t, D14\n\
support = cpu\nsources = general\n+++\nText.\n";

fn small() -> Catalogue {
    Catalogue::parse(&[file("a", A), file("b", B), file("c", C)])
}

#[test]
fn a_catalogue_orders_by_module_and_number_and_keeps_errors_apart() {
    let mut files = vec![file("a", A), file("b", B), file("c", C)];
    files.push(file("bad", "+++\nnot a lesson"));
    files.push(file("twice", B));
    let c = Catalogue::parse(&files);
    let ids: Vec<&str> = c.lessons.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["0.1", "1.1", "1.2"]);
    let bad: Vec<&str> = c.errors.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(bad, ["bad", "twice"]);
}

#[test]
fn for_your_pc_puts_the_lessons_of_active_advice_first() {
    let c = small();
    let f = facts(&[("cpu.vendor", "AuthenticAMD")]);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    let none = c.select(&m, &BTreeSet::new(), false);
    let ids = |s: &Selection<'_>| -> Vec<String> {
        s.for_you
            .iter()
            .map(|(l, linked)| format!("{}{}", l.id, if *linked { "*" } else { "" }))
            .collect()
    };
    assert_eq!(ids(&none), ["0.1", "1.1", "1.2"]);
    let active: BTreeSet<String> = ["D14".to_owned()].into();
    // Both linked lessons rise, in module order.
    assert_eq!(ids(&c.select(&m, &active, false)), ["1.1*", "1.2*", "0.1"]);
    assert_eq!(c.for_rule(&m, "D14").map(|l| l.id.as_str()), Some("1.1"));
    assert_eq!(
        c.for_rule(&m, "GAME.cpu1t").map(|l| l.id.as_str()),
        Some("1.1")
    );
    assert_eq!(c.for_rule(&m, "D5"), None);
    assert_eq!(c.for_support(&m, "cpu").map(|l| l.id.as_str()), Some("1.1"));
    assert_eq!(c.for_support(&m, "gpu"), None);
}

#[test]
fn other_hardware_shows_only_with_show_all_topics() {
    let c = small();
    let f = facts(&[("cpu.vendor", "GenuineIntel")]);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    let s = c.select(&m, &BTreeSet::new(), false);
    assert_eq!(s.other, 1);
    let shown: Vec<(u8, usize)> = s.modules.iter().map(|(m, l)| (*m, l.len())).collect();
    assert_eq!(shown, [(0, 1), (1, 1)]);
    let all = c.select(&m, &BTreeSet::new(), true);
    let flags: Vec<(String, bool)> = all
        .modules
        .iter()
        .flat_map(|(_, l)| l.iter().map(|(l, a)| (l.id.clone(), *a)))
        .collect();
    assert_eq!(
        flags,
        [
            ("0.1".to_owned(), true),
            ("1.1".to_owned(), true),
            ("1.2".to_owned(), false)
        ]
    );
    // An AMD lesson is not "Why?" of an Intel PC's D14.
    assert_eq!(c.for_rule(&m, "D14").map(|l| l.id.as_str()), Some("1.1"));
    // Without an inventory only the lessons that need no fact show.
    let none = c.select(&Machine::NONE, &BTreeSet::new(), false);
    assert_eq!(none.for_you.len(), 2);
}

#[test]
fn rendering_follows_the_conditions_and_drops_empty_sections() {
    let c = small();
    let b = c.get("0.1").expect("lesson");
    let p = profile();
    let text = |r: &Rendered| -> Vec<String> {
        r.essentials.iter().map(|s| s.text().to_owned()).collect()
    };
    let f = facts(&[("cpu.smt", "yes"), ("cpu.name", "Test CPU")]);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    assert_eq!(
        text(&render(b, &m, &p, false)),
        [
            "Text.",
            "Empty section",
            "Two threads.",
            "Slot section",
            "The CPU is Test CPU."
        ]
    );
    let f = facts(&[("cpu.smt", "no")]);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    // No name: the paragraph and then its heading go.
    assert_eq!(
        text(&render(b, &m, &p, false)),
        ["Text.", "Empty section", "One thread."]
    );
    // Unknown: neither branch, and the section's heading goes.
    assert_eq!(text(&render(b, &Machine::NONE, &p, false)), ["Text."]);
    // The general form shows no branch of a block without [general], and no slot.
    assert_eq!(text(&render(b, &m, &p, true)), ["Text."]);
}

const D: &str = "+++\nid = 2.1\ntitle = General\nmodule = 2\napplies = always\nlinks =\nsources = general\n+++\n\
Before.\n\n[if cpu.smt = \"yes\"]\nYour cores run two threads.\n[else]\nYour cores run one thread.\n[general]\nCores run one or two threads.\n[end]\n\n[if has(cpu.name)]\nNamed.\n[general]\nAny name.\n[end]\n";

#[test]
fn the_general_branch_shows_in_the_general_form_only() {
    let c = Catalogue::parse(&[file("d", D)]);
    let d = c.get("2.1").expect("lesson");
    let p = profile();
    let text = |r: &Rendered| -> Vec<String> {
        r.essentials.iter().map(|s| s.text().to_owned()).collect()
    };
    let f = facts(&[("cpu.smt", "no"), ("cpu.name", "X")]);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    assert_eq!(
        text(&render(d, &m, &p, false)),
        ["Before.", "Your cores run one thread.", "Named."]
    );
    assert_eq!(
        text(&render(d, &m, &p, true)),
        ["Before.", "Cores run one or two threads.", "Any name."]
    );
    // Unknown in the specific form: nothing, the general branch included.
    assert_eq!(text(&render(d, &Machine::NONE, &p, false)), ["Before."]);
}

#[test]
fn item_ids_name_their_rule() {
    assert_eq!(rule_of("D2 stability watch"), "D2");
    assert_eq!(rule_of("GAME.display"), "GAME.display");
    assert_eq!(rule_of("  "), "");
}

/// The vendor markers of a lesson's condition: the CPU vendor strings and PCI vendor prefixes it requires.
fn markers(l: &Lesson) -> Vec<String> {
    l.applies
        .required_texts()
        .into_iter()
        .filter(|(k, _, v)| {
            (k == "cpu.vendor" && v.starts_with(char::is_alphabetic))
                || (k.ends_with(".device") && v.ends_with(':'))
        })
        .map(|(_, _, v)| v)
        .collect()
}

/// No lesson whose condition names a vendor shows on random facts of other vendors' hardware (every lesson of
/// `lessons::ALL`, so the lessons added later are covered).
#[test]
fn no_vendor_lesson_shows_on_another_vendors_hardware() {
    let c = catalogue();
    assert!(c.errors.is_empty(), "{:?}", c.errors);
    const CPUS: [&str; 3] = ["AuthenticAMD", "GenuineIntel", "CentaurHauls"];
    const GPUS: [&str; 4] = ["1002:7550", "10DE:2684", "8086:A780", "1414:008C"];
    const OTHER: [(&str, &[&str]); 8] = [
        ("cpu.hybrid", &["yes", "no"]),
        ("cpu.smt", &["yes", "no"]),
        ("cpu.pkg0.ccd0.l3_bytes", &["100663296", "33554432"]),
        ("cpu.pkg0.ccd1.l3_bytes", &["100663296", "33554432"]),
        ("cpu.pkg0.ccd0.kind", &["ccd", "p_cores", "cores"]),
        ("gpu.0.kind", &["discrete", "integrated"]),
        ("gpu.1.kind", &["discrete", "integrated"]),
        ("memory.0.speed", &["6000 MT/s", "4800 MT/s"]),
    ];
    for l in &c.lessons {
        let marks = markers(l);
        if marks.is_empty() {
            continue;
        }
        perfy_testkit::check(&format!("learn-vendor-{}", l.id), 2_000, |rng, _| {
            let mut f = BTreeMap::new();
            let cpus: Vec<&str> = CPUS
                .iter()
                .copied()
                .filter(|v| !marks.iter().any(|m| m == v))
                .collect();
            if let Some(cpu) = cpus.get(rng.below(cpus.len() as u64) as usize) {
                f.insert("cpu.vendor".to_owned(), (*cpu).to_owned());
            }
            let gpus: Vec<&str> = GPUS
                .iter()
                .copied()
                .filter(|g| !marks.iter().any(|m| g.starts_with(m.as_str())))
                .collect();
            for i in 0..rng.below(3) {
                if let Some(g) = gpus.get(rng.below(gpus.len() as u64) as usize) {
                    f.insert(format!("gpu.{i}.device"), (*g).to_owned());
                }
            }
            for (key, values) in OTHER {
                if rng.chance(0.7) {
                    let v = values[rng.below(values.len() as u64) as usize];
                    f.insert(key.to_owned(), v.to_owned());
                }
            }
            let m = Machine {
                facts: Some(&f),
                sources: None,
            };
            if l.applies.eval(&m) == Truth::True {
                let shown: Vec<String> = f.iter().map(|(k, v)| format!("{k}={v}")).collect();
                return Err(format!("{} shows on {}", l.id, shown.join(", ")));
            }
            Ok(())
        });
    }
}

/// The rendered text of every lesson on random facts never panics, never holds a control character and stays
/// within its bounds.
#[test]
fn rendering_every_lesson_on_random_facts_never_panics() {
    let c = catalogue();
    let p = profile();
    perfy_testkit::check("learn-render", 500, |rng, _| {
        let mut f = BTreeMap::new();
        const VALUES: [&str; 8] = [
            "yes",
            "no",
            "AuthenticAMD",
            "100663296",
            "NaN",
            "-1",
            "\u{202e}x\n",
            "",
        ];
        for key in [
            "cpu.vendor",
            "cpu.smt",
            "cpu.name",
            "cpu.pkg0.ccd0.l3_bytes",
            "cpu.pkg0.ccd1.l3_bytes",
            "cpu.pkg0.ccd0.kind",
            "cpu.pkg0.ccd0.cores",
            "gpu.0.name",
            "gpu.0.kind",
        ] {
            if rng.chance(0.6) {
                f.insert(
                    key.to_owned(),
                    VALUES[rng.below(VALUES.len() as u64) as usize].to_owned(),
                );
            }
        }
        let m = Machine {
            facts: Some(&f),
            sources: None,
        };
        for l in &c.lessons {
            for general in [false, true] {
                let r = render(l, &m, &p, general);
                for s in r.essentials.iter().chain(&r.more) {
                    if s.text().chars().any(char::is_control) {
                        return Err(format!("{}: {}", l.id, s.text().escape_debug()));
                    }
                }
            }
        }
        Ok(())
    });
}
