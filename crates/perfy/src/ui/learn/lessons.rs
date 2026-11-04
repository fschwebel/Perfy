//! The lessons of Know your PC, compiled in (`include_str!`, as `ui::changelog` and `ui::licence` do), and the
//! wording checks every lesson passes (docs/design/ui.md section 3.10): the window's words rules
//! (`perfy_analyze::advice::words::problems`) plus the instruction and verdict forms that belong to Advice, not to a
//! lesson. Know your PC is the theory, Advice the practice.

/// One lesson file: its path under `learn/lessons/` and its text.
#[derive(Debug, Clone, Copy)]
pub struct File {
    pub path: &'static str,
    pub text: &'static str,
}

/// Every lesson, one entry per file under `learn/lessons/m<module>/l<module>_<n>.md`.
pub const ALL: &[File] = &[
    File {
        path: "m0/l0_1.md",
        text: include_str!("lessons/m0/l0_1.md"),
    },
    File {
        path: "m0/l0_2.md",
        text: include_str!("lessons/m0/l0_2.md"),
    },
    File {
        path: "m0/l0_3.md",
        text: include_str!("lessons/m0/l0_3.md"),
    },
    File {
        path: "m1/l1_1.md",
        text: include_str!("lessons/m1/l1_1.md"),
    },
    File {
        path: "m1/l1_2.md",
        text: include_str!("lessons/m1/l1_2.md"),
    },
    File {
        path: "m1/l1_3.md",
        text: include_str!("lessons/m1/l1_3.md"),
    },
    File {
        path: "m1/l1_4.md",
        text: include_str!("lessons/m1/l1_4.md"),
    },
    File {
        path: "m1/l1_5.md",
        text: include_str!("lessons/m1/l1_5.md"),
    },
    File {
        path: "m1/l1_6.md",
        text: include_str!("lessons/m1/l1_6.md"),
    },
    File {
        path: "m1/l1_7.md",
        text: include_str!("lessons/m1/l1_7.md"),
    },
    File {
        path: "m2/l2_1.md",
        text: include_str!("lessons/m2/l2_1.md"),
    },
    File {
        path: "m2/l2_2.md",
        text: include_str!("lessons/m2/l2_2.md"),
    },
    File {
        path: "m2/l2_3.md",
        text: include_str!("lessons/m2/l2_3.md"),
    },
    File {
        path: "m2/l2_4.md",
        text: include_str!("lessons/m2/l2_4.md"),
    },
    File {
        path: "m3/l3_1.md",
        text: include_str!("lessons/m3/l3_1.md"),
    },
    File {
        path: "m3/l3_2.md",
        text: include_str!("lessons/m3/l3_2.md"),
    },
    File {
        path: "m3/l3_3.md",
        text: include_str!("lessons/m3/l3_3.md"),
    },
    File {
        path: "m3/l3_4.md",
        text: include_str!("lessons/m3/l3_4.md"),
    },
    File {
        path: "m3/l3_5.md",
        text: include_str!("lessons/m3/l3_5.md"),
    },
    File {
        path: "m3/l3_6.md",
        text: include_str!("lessons/m3/l3_6.md"),
    },
    File {
        path: "m3/l3_7.md",
        text: include_str!("lessons/m3/l3_7.md"),
    },
    File {
        path: "m4/l4_1.md",
        text: include_str!("lessons/m4/l4_1.md"),
    },
    File {
        path: "m4/l4_2.md",
        text: include_str!("lessons/m4/l4_2.md"),
    },
    File {
        path: "m4/l4_3.md",
        text: include_str!("lessons/m4/l4_3.md"),
    },
    File {
        path: "m4/l4_4.md",
        text: include_str!("lessons/m4/l4_4.md"),
    },
    File {
        path: "m5/l5_1.md",
        text: include_str!("lessons/m5/l5_1.md"),
    },
    File {
        path: "m5/l5_2.md",
        text: include_str!("lessons/m5/l5_2.md"),
    },
    File {
        path: "m5/l5_3.md",
        text: include_str!("lessons/m5/l5_3.md"),
    },
    File {
        path: "m5/l5_4.md",
        text: include_str!("lessons/m5/l5_4.md"),
    },
    File {
        path: "m6/l6_1.md",
        text: include_str!("lessons/m6/l6_1.md"),
    },
    File {
        path: "m6/l6_2.md",
        text: include_str!("lessons/m6/l6_2.md"),
    },
    File {
        path: "m6/l6_3.md",
        text: include_str!("lessons/m6/l6_3.md"),
    },
    File {
        path: "m6/l6_4.md",
        text: include_str!("lessons/m6/l6_4.md"),
    },
    File {
        path: "m6/l6_5.md",
        text: include_str!("lessons/m6/l6_5.md"),
    },
    File {
        path: "m6/l6_6.md",
        text: include_str!("lessons/m6/l6_6.md"),
    },
    File {
        path: "m7/l7_1.md",
        text: include_str!("lessons/m7/l7_1.md"),
    },
    File {
        path: "m7/l7_2.md",
        text: include_str!("lessons/m7/l7_2.md"),
    },
    File {
        path: "m8/l8_1.md",
        text: include_str!("lessons/m8/l8_1.md"),
    },
    File {
        path: "m8/l8_2.md",
        text: include_str!("lessons/m8/l8_2.md"),
    },
    File {
        path: "m8/l8_3.md",
        text: include_str!("lessons/m8/l8_3.md"),
    },
    File {
        path: "m9/l9_1.md",
        text: include_str!("lessons/m9/l9_1.md"),
    },
    File {
        path: "m9/l9_2.md",
        text: include_str!("lessons/m9/l9_2.md"),
    },
    File {
        path: "m9/l9_3.md",
        text: include_str!("lessons/m9/l9_3.md"),
    },
    File {
        path: "m9/l9_4.md",
        text: include_str!("lessons/m9/l9_4.md"),
    },
];

/// The modules' titles, by number.
pub const MODULES: [&str; 10] = [
    "Reading Perfy",
    "Processor",
    "Memory",
    "Graphics",
    "Storage",
    "Power and cooling",
    "Your workloads",
    "BIOS, firmware and drivers",
    "Laptops",
    "Windows and background",
];

/// The title of module `m`.
pub fn module_title(m: u8) -> &'static str {
    MODULES
        .get(usize::from(m))
        .copied()
        .unwrap_or("Other topics")
}

/// Verbs that make a sentence an instruction when they open it.
const IMPERATIVES: [&str; 43] = [
    "enable",
    "disable",
    "set",
    "buy",
    "update",
    "upgrade",
    "raise",
    "lower",
    "increase",
    "decrease",
    "reduce",
    "install",
    "uninstall",
    "turn",
    "change",
    "check",
    "open",
    "close",
    "run",
    "try",
    "use",
    "consider",
    "switch",
    "replace",
    "move",
    "remove",
    "select",
    "choose",
    "keep",
    "avoid",
    "make",
    "add",
    "go",
    "click",
    "press",
    "reset",
    "restart",
    "reboot",
    "apply",
    "adjust",
    "overclock",
    "undervolt",
    "tune",
];

/// Phrases of advice or of a verdict on this PC.
const PHRASES: [&str; 26] = [
    "you should",
    "you must",
    "you need to",
    "you can set",
    "you can change",
    "we recommend",
    "recommend",
    "consider",
    "make sure",
    "be sure",
    "too low",
    "too high",
    "too hot",
    "too slow",
    "too little",
    "too much",
    "is limited by",
    "are limited by",
    "was limited by",
    "were limited by",
    "runs below",
    "below its rating",
    "is wrong",
    "misconfigured",
    "not optimal",
    "suboptimal",
];

/// Units of a value someone could type into a setting.
const SETTING_UNITS: [&str; 7] = ["MT/s", "W", "%", "MHz", "GHz", "mV", "V"];

/// Whether the bytes before `at` and after `end` of `text` are word boundaries (start and end of a word).
fn at_word_start(text: &str, at: usize) -> bool {
    text.get(..at)
        .and_then(|head| head.chars().next_back())
        .is_none_or(|c| !c.is_alphanumeric())
}

/// The sentences of `text`: split after ". ", "! ", "? ", ": " and "; ".
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    for (i, pair) in bytes.windows(2).enumerate() {
        if let [a, b' '] = pair
            && matches!(a, b'.' | b'!' | b'?' | b':' | b';')
        {
            if let Some(s) = text.get(start..=i) {
                out.push(s);
            }
            start = i.saturating_add(2);
        }
    }
    if let Some(s) = text.get(start..) {
        out.push(s);
    }
    out
}

/// The wording problems of one text of a lesson (a title, heading, paragraph or item, its slots written as a
/// number): the window's words rules, an instruction (a sentence opened by a verb of [`IMPERATIVES`]), a phrase of
/// [`PHRASES`], and a value to set (a sentence with
/// "set" and a number with a unit of [`SETTING_UNITS`]).
pub fn problems(text: &str) -> Vec<String> {
    let mut out = perfy_analyze::advice::words::problems(text);
    let lower = text.to_lowercase();
    for phrase in PHRASES {
        for (at, _) in lower.match_indices(phrase) {
            if !at_word_start(&lower, at) {
                continue;
            }
            let quoted = text.get(..at).is_some_and(|head| head.ends_with('"'));
            if phrase.ends_with("limited by") && quoted {
                continue;
            }
            out.push(format!("verdict or advice \"{phrase}\""));
        }
    }
    for sentence in sentences(text) {
        let first: String = sentence
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .chars()
            .take_while(|c| c.is_alphabetic())
            .collect::<String>()
            .to_lowercase();
        if IMPERATIVES.contains(&first.as_str()) {
            out.push(format!("instruction \"{first}\""));
        }
        let words: Vec<&str> = sentence
            .split(|c: char| c.is_whitespace() || c == '\u{a0}')
            .collect();
        let sets = words.iter().any(|w| {
            matches!(
                w.trim_matches(|c: char| !c.is_alphanumeric())
                    .to_lowercase()
                    .as_str(),
                "set" | "sets" | "setting"
            )
        });
        let valued = words.windows(2).any(|pair| match pair {
            [n, unit] => {
                n.chars().any(|c| c.is_ascii_digit())
                    && SETTING_UNITS.contains(&unit.trim_end_matches([',', '.', ';', ')']))
            }
            _ => false,
        }) || words
            .iter()
            .any(|w| w.ends_with('%') && w.chars().any(|c| c.is_ascii_digit()));
        if sets && valued {
            out.push("a value to set".to_owned());
        }
    }
    out
}

/// `text` lower-cased, with every run of white space (no-break spaces included) as one space.
pub fn normalized(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c == '\u{a0}')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The clauses of an Advice action that a lesson must not repeat: its parts between ". ", ": " and "; " of at
/// least five words, normalized.
pub fn action_clauses(action: &str) -> Vec<String> {
    sentences(action)
        .into_iter()
        .map(|s| normalized(s.trim_end_matches(['.', ':', ';'])))
        .filter(|s| s.split(' ').count() >= 5)
        .collect()
}

/// How a lesson text repeats Advice: it is an Advice item's title (or holds a title of three words or more), or it
/// holds a clause of an Advice action ([`action_clauses`]).
pub fn overlaps(text: &str, titles: &[String], clauses: &[String]) -> Vec<String> {
    let t = normalized(text);
    let mut out = Vec::new();
    for title in titles {
        let n = normalized(title);
        if n.is_empty() {
            continue;
        }
        if t == n || (n.split(' ').count() >= 3 && t.contains(&n)) {
            out.push(format!("Advice title \"{title}\""));
        }
    }
    for clause in clauses {
        if t.contains(clause.as_str()) {
            out.push(format!("Advice action \"{clause}\""));
        }
    }
    out
}

#[cfg(test)]
#[path = "lessons_tests.rs"]
mod tests;
