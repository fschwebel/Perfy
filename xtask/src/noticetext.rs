//! The licence texts behind `THIRD-PARTY-NOTICES.txt` ([`crate::notices`]): licence expressions, the licences a file
//! holds, the copyright lines above a licence's own words, and the page itself. Pure functions over text, no file
//! access.
//!
//! A licence file is cut in two: the lines that name the copyright holders, kept for every work, and the licence's own
//! words, printed once for all the works that carry the same words (white space and the shape of the quotation marks
//! aside). Nothing else is normalised: two MIT files that differ by one word are two texts.

use std::collections::{BTreeMap, BTreeSet};

/// A licence this package may use, and how its text is recognised in a file.
#[derive(Debug)]
pub struct Known {
    /// The SPDX identifier (or exception identifier).
    pub id: &'static str,
    pub title: &'static str,
    /// Words the text holds, as [`flat`] writes them.
    has: &'static [&'static str],
    /// Words the text does not hold (they belong to a neighbour of this licence).
    lacks: &'static [&'static str],
    /// How the first line of the licence's own words starts, as [`flat`] writes it; the lines above it name the
    /// holders. Empty: the whole file is the licence's own words.
    starts: &'static str,
    /// The line that ends the licence's own words, as [`flat`] writes it; empty: the end of the file.
    ends: &'static str,
}

/// The licences Perfy (GPL-3.0-or-later) accepts for what it ships, the preferred one first: of a choice of licences,
/// the one highest in this list is used. A licence that is not here stops the build of the notices, so a new one is
/// read before it ships.
pub const KNOWN: &[Known] = &[
    Known {
        id: "MIT",
        title: "MIT License",
        has: &[
            "to any person obtaining a copy of this software and associated documentation files",
        ],
        lacks: &[],
        starts: "permission is hereby granted",
        ends: "",
    },
    Known {
        id: "ISC",
        title: "ISC License",
        has: &[
            "permission to use, copy, modify, and/or distribute this software for any purpose",
            "provided that the above copyright notice",
        ],
        lacks: &[],
        starts: "permission to use",
        ends: "",
    },
    Known {
        id: "BSD-2-Clause",
        title: "BSD 2-Clause License",
        has: &["redistribution and use in source and binary forms"],
        lacks: &["neither the name"],
        starts: "redistribution and use",
        ends: "",
    },
    Known {
        id: "BSD-3-Clause",
        title: "BSD 3-Clause License",
        has: &[
            "redistribution and use in source and binary forms",
            "neither the name",
        ],
        lacks: &[],
        starts: "redistribution and use",
        ends: "",
    },
    Known {
        id: "Zlib",
        title: "zlib License",
        has: &["this software is provided 'as-is', without any express or implied warranty"],
        lacks: &[],
        starts: "this software is provided",
        ends: "",
    },
    Known {
        id: "BSL-1.0",
        title: "Boost Software License, Version 1.0",
        has: &["boost software license - version 1.0"],
        lacks: &[],
        starts: "",
        ends: "",
    },
    Known {
        id: "Unicode-3.0",
        title: "Unicode License v3",
        has: &["unicode license v3"],
        lacks: &[],
        starts: "notice to user",
        ends: "",
    },
    Known {
        id: "OFL-1.1",
        title: "SIL Open Font License, Version 1.1",
        has: &["sil open font license version 1.1"],
        lacks: &[],
        starts: "this font software is licensed under the sil open font license",
        ends: "",
    },
    Known {
        id: "Ubuntu-font-1.0",
        title: "Ubuntu Font Licence, Version 1.0",
        has: &["ubuntu font licence version 1.0"],
        lacks: &[],
        starts: "",
        ends: "",
    },
    Known {
        id: "Apache-2.0",
        title: "Apache License, Version 2.0",
        has: &[
            "apache license version 2.0",
            "terms and conditions for use, reproduction, and distribution",
        ],
        lacks: &[],
        starts: "",
        ends: "end of terms and conditions",
    },
    Known {
        id: "LLVM-exception",
        title: "LLVM Exceptions to the Apache License, Version 2.0",
        has: &["llvm exceptions to the apache 2.0 license"],
        lacks: &[],
        starts: "---- llvm exceptions",
        ends: "",
    },
];

/// The place of a licence in [`KNOWN`], which is also its preference.
fn rank(id: &str) -> Option<usize> {
    KNOWN.iter().position(|k| k.id == id)
}

pub fn known(id: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|k| k.id == id)
}

/// `text` for comparisons: lower case, straight quotation marks, every run of white space as one space.
fn flat(text: &str) -> String {
    straight(text).to_lowercase()
}

/// `text` with straight quotation marks and every run of white space as one space: two texts are the same one when
/// this is equal.
fn straight(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            other => other,
        })
        .collect()
}

/// `text` ready to be printed: LF line ends, no byte order mark, no control character, no trailing white space, no
/// blank line at either end.
pub fn clean(text: &str) -> String {
    let lines: Vec<String> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|l| {
            l.replace('\t', "    ")
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    let first = lines.iter().position(|l| !l.is_empty()).unwrap_or(0);
    let last = lines
        .iter()
        .rposition(|l| !l.is_empty())
        .map_or(first, |i| i + 1);
    lines[first..last].join("\n")
}

/// One licence of an expression, with its exception (`Apache-2.0 WITH LLVM-exception`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub id: String,
    pub exception: Option<String>,
}

impl Term {
    /// The texts this licence needs: its own and its exception's.
    pub fn texts(&self) -> Vec<&str> {
        std::iter::once(self.id.as_str())
            .chain(self.exception.as_deref())
            .collect()
    }
}

impl std::fmt::Display for Term {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.exception {
            Some(e) => write!(f, "{} WITH {e}", self.id),
            None => write!(f, "{}", self.id),
        }
    }
}

/// The licences that apply together.
pub type Together = Vec<Term>;

/// The choices of a licence expression (SPDX, or the older `MIT/Apache-2.0`), each the list of the licences that
/// apply together.
pub fn choices(expression: &str) -> Result<Vec<Together>, String> {
    let spaced = expression
        .replace('(', " ( ")
        .replace(')', " ) ")
        .replace('/', " OR ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut at = 0;
    let out = any_of(&tokens, &mut at)
        .filter(|_| at == tokens.len())
        .ok_or_else(|| format!("the licence expression {expression:?} cannot be read"))?;
    Ok(out)
}

fn any_of(tokens: &[&str], at: &mut usize) -> Option<Vec<Together>> {
    let mut out = all_of(tokens, at)?;
    while tokens.get(*at) == Some(&"OR") {
        *at += 1;
        out.extend(all_of(tokens, at)?);
    }
    Some(out)
}

fn all_of(tokens: &[&str], at: &mut usize) -> Option<Vec<Together>> {
    let mut out = one_of(tokens, at)?;
    while tokens.get(*at) == Some(&"AND") {
        *at += 1;
        let right = one_of(tokens, at)?;
        out = out
            .iter()
            .flat_map(|l| {
                right.iter().map(move |r| {
                    let mut both = l.clone();
                    both.extend(r.iter().filter(|t| !l.contains(t)).cloned());
                    both
                })
            })
            .collect();
    }
    Some(out)
}

fn one_of(tokens: &[&str], at: &mut usize) -> Option<Vec<Together>> {
    let token = *tokens.get(*at)?;
    *at += 1;
    match token {
        "(" => {
            let inner = any_of(tokens, at)?;
            (tokens.get(*at) == Some(&")")).then(|| {
                *at += 1;
                inner
            })
        }
        ")" | "OR" | "AND" | "WITH" => None,
        id => {
            let exception = if tokens.get(*at) == Some(&"WITH") {
                *at += 1;
                let e = (*tokens.get(*at)?).to_owned();
                *at += 1;
                Some(e)
            } else {
                None
            };
            Some(vec![vec![Term {
                id: id.to_owned(),
                exception,
            }]])
        }
    }
}

/// The licences of [`KNOWN`] whose text `text` holds.
pub fn licences_in(text: &str) -> Vec<&'static str> {
    let text = flat(text);
    KNOWN
        .iter()
        .filter(|k| {
            k.has.iter().all(|m| text.contains(m)) && !k.lacks.iter().any(|m| text.contains(m))
        })
        .map(|k| k.id)
        .collect()
}

/// Whether a line above the licence's own words is only a title or a rule, not the name of a holder.
fn is_title(line: &str) -> bool {
    const TITLES: &[&str] = &[
        "mit license",
        "the mit license",
        "the mit license (mit)",
        "isc license",
        "isc license (isc)",
        "bsd 2-clause license",
        "bsd 3-clause license",
        "zlib license",
        "unicode license v3",
        "copyright and permission notice",
    ];
    let line = flat(line.trim_matches(|c: char| "#*=-_ ".contains(c)));
    line.is_empty() || TITLES.contains(&line.as_str())
}

/// A line that names a copyright holder, and not the blank of a licence's model notice (`Copyright [yyyy]`).
fn is_copyright(line: &str) -> bool {
    let line = flat(line);
    line.starts_with("copyright ")
        && !["[yyyy]", "{yyyy}", "<year>"]
            .iter()
            .any(|m| line.contains(m))
}

/// The copyright lines and the licence's own words of `text`, a file that holds the licence `id`.
pub fn split(id: &str, text: &str) -> Result<(Vec<String>, String), String> {
    let known = known(id).ok_or_else(|| format!("unknown licence {id}"))?;
    let text = clean(text);
    let lines: Vec<&str> = text.lines().collect();
    let start = if known.starts.is_empty() {
        0
    } else {
        lines
            .iter()
            .position(|l| flat(l).starts_with(known.starts))
            .ok_or_else(|| format!("the {id} text does not start with {:?}", known.starts))?
    };
    let end = if known.ends.is_empty() {
        lines.len()
    } else {
        lines
            .iter()
            .position(|l| flat(l).contains(known.ends))
            .map_or(lines.len(), |i| i + 1)
    };
    let holders = lines[..start]
        .iter()
        .filter(|l| !is_title(l))
        .chain(lines[end..].iter().filter(|l| is_copyright(l)))
        .map(|l| l.trim().to_owned())
        .collect();
    Ok((holders, outdent(&clean(&lines[start..end].join("\n")))))
}

/// `text` without the white space that starts all of its lines.
fn outdent(text: &str) -> String {
    let margin = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    text.lines()
        .map(|l| l.get(margin..).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A licence text that applies to one work, with the lines that name its holders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The identifier and the title of the licence.
    pub id: String,
    pub title: String,
    /// The work, as the list names it.
    pub work: String,
    pub holders: Vec<String>,
    pub body: String,
}

/// One work of the package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Work {
    pub name: String,
    pub version: String,
    /// The licence expression as its publisher writes it, and what Perfy uses of it when it is a choice.
    pub licence: String,
    pub used: String,
    pub source: String,
    /// The files of the package that hold it.
    pub held_by: String,
    /// What else the list says of it: where its licence text is, or that no notice is asked.
    pub note: Option<String>,
    pub parts: Vec<Part>,
}

impl Work {
    pub fn label(&self) -> String {
        label(&self.name, &self.version)
    }
}

/// How the list and the notices name a work.
pub fn label(name: &str, version: &str) -> String {
    if version.is_empty() {
        name.to_owned()
    } else {
        format!("{name} {version}")
    }
}

/// The licence files of a work's package: file name and text.
pub type Files = [(String, String)];

/// The licences used of `expression`, and the notices they ask for. Of several choices, one whose texts are all in
/// `files` comes first, then the order of [`KNOWN`]. A licence with no text in `files` gets its standard text from
/// `standard`, with `authors` in place of the missing copyright lines.
pub fn parts_of(
    work: &str,
    expression: &str,
    files: &Files,
    authors: &[String],
    standard: &BTreeMap<String, String>,
) -> Result<(String, Vec<Part>), String> {
    let held: Vec<(&(String, String), Vec<&str>)> =
        files.iter().map(|f| (f, licences_in(&f.1))).collect();
    // The file that holds `id` and as little else as possible.
    let file_of = |id: &str| {
        held.iter()
            .filter(|(_, ids)| ids.contains(&id))
            .min_by_key(|((name, _), ids)| (ids.len(), name.clone()))
            .map(|((_, text), _)| text)
    };
    let all = choices(expression)?;
    let chosen = all
        .iter()
        .filter_map(|together| {
            let texts: Vec<&str> = together.iter().flat_map(Term::texts).collect();
            let mut ranks: Vec<usize> = texts.iter().map(|id| rank(id)).collect::<Option<_>>()?;
            ranks.sort_unstable_by(|a, b| b.cmp(a));
            let missing = texts.iter().filter(|id| file_of(id).is_none()).count();
            Some(((missing, ranks), together))
        })
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, together)| together)
        .ok_or_else(|| {
            format!(
                "{work}: no licence of {expression:?} is on the list of KNOWN in xtask/src/noticetext.rs; read the \
                 licence, check that a GPL-3.0-or-later program may use it, then add it there"
            )
        })?;
    let mut parts = Vec::new();
    for id in chosen.iter().flat_map(Term::texts) {
        let title = known(id).map_or(id, |k| k.title);
        let (mut holders, body, from_package) = match file_of(id) {
            Some(text) => {
                let (holders, body) = split(id, text).map_err(|e| format!("{work}: {e}"))?;
                (holders, body, true)
            }
            None => {
                let text = standard.get(id).ok_or_else(|| {
                    format!("{work}: its package holds no {id} text and no standard text of {id} is at hand")
                })?;
                let (_, body) = split(id, text).map_err(|e| format!("{work}: {e}"))?;
                (Vec::new(), body, false)
            }
        };
        if holders.is_empty() {
            let why = if from_package {
                "Its licence file names no copyright holder."
            } else if files.is_empty() {
                "Its package holds no licence file; this is the standard text."
            } else {
                "Its package holds no text of this licence; this is the standard text."
            };
            holders.push(match authors {
                [] => format!("{why} Its authors are at its source address."),
                [one] => format!("{why} Author: {one}"),
                many => format!("{why} Authors: {}", many.join(", ")),
            });
        }
        parts.push(Part {
            id: id.to_owned(),
            title: title.to_owned(),
            work: work.to_owned(),
            holders,
            body,
        });
    }
    let used = chosen
        .iter()
        .map(Term::to_string)
        .collect::<Vec<_>>()
        .join(" AND ");
    Ok((used, parts))
}

const RULE: &str =
    "================================================================================";
const THIN: &str =
    "--------------------------------------------------------------------------------";

/// The file: the introduction, one list of every work (a title per group of works), then every licence text once with
/// the works it covers and their copyright lines.
pub fn render(introduction: &str, groups: &[(&str, Vec<Work>)]) -> Result<String, String> {
    let mut out = String::new();
    let mut line = |text: &str| {
        out.push_str(text.trim_end());
        out.push('\n');
    };
    line(introduction.trim_end());
    line("");
    line(RULE);
    line("PART 1: THE WORKS");
    line(RULE);
    let mut seen = BTreeSet::new();
    for (title, works) in groups {
        line("");
        line(title);
        line(THIN);
        for w in works {
            if !seen.insert(w.label()) {
                return Err(format!("{} is listed twice", w.label()));
            }
            line("");
            line(&w.label());
            line(&if w.used == w.licence {
                format!("  Licence: {}", w.licence)
            } else {
                format!("  Licence: {} (used here: {})", w.licence, w.used)
            });
            line(&format!("  Source: {}", w.source));
            line(&format!("  In: {}", w.held_by));
            if let Some(note) = &w.note {
                line(&format!("  Note: {note}"));
            }
        }
    }
    line("");
    line(RULE);
    line("PART 2: THE COPYRIGHT NOTICES AND THE LICENCE TEXTS");
    line(RULE);
    line("");
    line("Each licence text is printed once, under the works it covers and their copyright lines.");

    // One entry per (licence, words), the works in the order of the list.
    let mut texts: Vec<(usize, String, Vec<&Part>)> = Vec::new();
    for part in groups.iter().flat_map(|(_, w)| w).flat_map(|w| &w.parts) {
        let order = rank(&part.id).unwrap_or(KNOWN.len());
        let words = straight(&part.body);
        match texts
            .iter_mut()
            .find(|(_, w, parts)| *w == words && parts.iter().all(|p| p.id == part.id))
        {
            Some((_, _, parts)) => parts.push(part),
            None => texts.push((order, words, vec![part])),
        }
    }
    // Stable: the licences in the order of KNOWN, the text that covers the most works first.
    texts.sort_by(|a, b| (a.0, b.2.len()).cmp(&(b.0, a.2.len())));
    for (n, (_, _, parts)) in texts.iter().enumerate() {
        let Some(first) = parts.first() else { continue };
        let wordings = texts
            .iter()
            .filter(|(_, _, p)| p.first().is_some_and(|p| p.id == first.id))
            .count();
        let number = texts
            .iter()
            .take(n + 1)
            .filter(|(_, _, p)| p.first().is_some_and(|p| p.id == first.id))
            .count();
        line("");
        line(RULE);
        line(&if wordings == 1 {
            first.title.clone()
        } else {
            format!("{} (wording {number} of {wordings})", first.title)
        });
        line(RULE);
        for part in parts {
            line("");
            line(&part.work);
            for holder in &part.holders {
                line(&format!("  {holder}"));
            }
        }
        line("");
        line(THIN);
        line("");
        // The same words come in short and in endless lines: the copy with the shortest lines reads best.
        let width = |p: &&&Part| p.body.lines().map(|l| l.chars().count()).max();
        line(
            parts
                .iter()
                .min_by_key(width)
                .map_or("", |p| p.body.as_str()),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIT_WORDS: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy of this \
                             software and associated documentation files (the \"Software\"), to deal in it.\n\nTHE \
                             SOFTWARE IS PROVIDED \"AS IS\".";

    fn shown(expression: &str) -> Vec<String> {
        choices(expression)
            .expect("readable")
            .iter()
            .map(|t| {
                t.iter()
                    .map(Term::to_string)
                    .collect::<Vec<_>>()
                    .join(" + ")
            })
            .collect()
    }

    #[test]
    fn an_expression_gives_its_choices() {
        assert_eq!(shown("MIT/Apache-2.0"), ["MIT", "Apache-2.0"]);
        assert_eq!(
            shown("(MIT OR Apache-2.0) AND Unicode-3.0"),
            ["MIT + Unicode-3.0", "Apache-2.0 + Unicode-3.0"]
        );
        assert_eq!(
            shown("Apache-2.0 WITH LLVM-exception AND (Apache-2.0 OR MIT)"),
            [
                "Apache-2.0 WITH LLVM-exception + Apache-2.0",
                "Apache-2.0 WITH LLVM-exception + MIT"
            ]
        );
    }

    #[test]
    fn a_broken_expression_is_refused() {
        for broken in ["", "MIT OR", "(MIT", "MIT)", "MIT Apache-2.0", "WITH MIT"] {
            assert!(choices(broken).is_err(), "{broken:?}");
        }
    }

    #[test]
    fn the_copyright_lines_are_cut_from_the_licence_words() {
        let text = format!(
            "\u{feff}# MIT License\r\n\r\nCopyright (c) 2020 A\r\nCopyright (c) 2021 B\r\n\r\n{MIT_WORDS}\r\n"
        );
        let (holders, body) = split("MIT", &text).expect("split");
        assert_eq!(holders, ["Copyright (c) 2020 A", "Copyright (c) 2021 B"]);
        assert_eq!(body, MIT_WORDS);
    }

    #[test]
    fn the_apache_model_notice_names_no_holder_and_a_filled_one_does() {
        let text = |last: &str| {
            format!(
                "Apache License\nVersion 2.0\nTERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION\n\nEND OF \
                 TERMS AND CONDITIONS\n\nAPPENDIX\n\n   {last}\n"
            )
        };
        let (none, words) = split(
            "Apache-2.0",
            &text("Copyright [yyyy] [name of copyright owner]"),
        )
        .expect("split");
        assert!(none.is_empty(), "{none:?}");
        assert!(words.ends_with("END OF TERMS AND CONDITIONS"), "{words}");
        let (one, same) = split("Apache-2.0", &text("Copyright 2022 C")).expect("split");
        assert_eq!(one, ["Copyright 2022 C"]);
        assert_eq!(words, same);
    }

    #[test]
    fn an_unknown_licence_is_refused_with_the_work_and_what_to_do() {
        let e = parts_of("thing 1.0", "SSPL-1.0", &[], &[], &BTreeMap::new()).expect_err("refused");
        assert!(
            e.contains("thing 1.0") && e.contains("noticetext.rs"),
            "{e}"
        );
    }

    /// The choice whose text the package holds comes before a preferred licence whose text it lacks.
    #[test]
    fn a_licence_whose_text_is_there_is_used_first() {
        let files = [("LICENSE-APACHE".to_owned(),
            "Apache License\nVersion 2.0\nTERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION\nEND OF TERMS \
             AND CONDITIONS".to_owned())];
        let (used, _) = parts_of("x 1", "MIT OR Apache-2.0", &files, &[], &BTreeMap::new())
            .expect("the package's text");
        assert_eq!(used, "Apache-2.0");
    }

    #[test]
    fn printed_text_holds_no_control_character_and_no_trailing_space() {
        assert_eq!(clean("\r\n a \u{c}\r\n\tb\r\n\r\n"), " a\n    b");
    }
}
