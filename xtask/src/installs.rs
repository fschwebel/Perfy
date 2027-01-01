//! Records of what is installed on the owner's PC in published text (item 737).
//!
//! The repository says that a version was built (`docs/dev/releases.tsv`) and published
//! (`docs/dev/github-releases.txt`), never that it is installed somewhere: that is a fact about a person's PC, not
//! about Perfy (AGENTS.md section 8). The leak check refuses the shapes such records take most often, in a file and in
//! a commit message, across a line end too:
//!
//! - "installed" directly before a Perfy version: "on the installed 0.x.y the page showed ...";
//! - a Perfy version with "installed" and a date: "0.x.y installed on <date>", "the release installed on <date> is
//!   0.x.y";
//! - a Perfy version "as installed": "Register 0.x.y as installed";
//! - "installed on", followed by the development PC, whatever it is.
//!
//! A version in which something was seen or measured is named as the version alone. "installed" without a version or
//! the development PC stays: it describes the setup, the service or the Sandbox runs.

/// How many words may stand between a version and "installed", and between "installed" and what makes it a record.
const NEAR: usize = 4;

/// A word of the text in lower case, without the punctuation around it.
struct Word<'a> {
    text: String,
    /// The word as written, for the end of a clause.
    raw: &'a str,
    /// Its 1-based line.
    line: usize,
}

impl Word<'_> {
    /// True when a clause or a table cell ends with this word.
    fn ends_clause(&self) -> bool {
        self.raw == "|" || self.raw.ends_with(['.', ';', ':'])
    }
}

fn words(text: &str) -> Vec<Word<'_>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for raw in line.split_whitespace() {
            let inner = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            // The signs of a comment or a list at the start of a line are no words; a cell border ends a clause.
            if inner.is_empty() && raw != "|" {
                continue;
            }
            out.push(Word {
                text: inner.to_ascii_lowercase(),
                raw,
                line: i + 1,
            });
        }
    }
    out
}

/// True for a version of Perfy as the packages number it (`0.<month>.<number>`), with or without `+<commit>`.
fn is_version(word: &str) -> bool {
    let number = word.split('+').next().unwrap_or_default();
    let mut parts = number.split('.');
    let digits = |p: Option<&str>, most: usize| {
        p.is_some_and(|p| (1..=most).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    };
    parts.next() == Some("0")
        && digits(parts.next(), 2)
        && digits(parts.next(), 4)
        && parts.next().is_none()
}

/// True for a date `20YY-MM-DD`, with or without a time after it.
fn is_date(word: &str) -> bool {
    let Some(day) = word.as_bytes().get(..10) else {
        return false;
    };
    day.starts_with(b"20")
        && day.iter().enumerate().all(|(i, &c)| {
            if i == 4 || i == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

fn on_the_development_pc(after: &[Word<'_>]) -> bool {
    after
        .windows(2)
        .any(|w| w[0].text == "development" && w[1].text == "pc")
}

/// The words of `all` from `from` on that belong to the same clause, at most `most` of them.
fn clause<'a, 'b>(all: &'a [Word<'b>], from: usize, most: usize) -> &'a [Word<'b>] {
    let rest = all.get(from..).unwrap_or_default();
    let end = rest
        .iter()
        .take(most)
        .position(Word::ends_clause)
        .map_or(most.min(rest.len()), |i| i + 1);
    &rest[..end]
}

/// The 1-based lines of `text` that hold a record of an install (see the module comment), each once.
pub fn lines(text: &[u8]) -> Vec<usize> {
    if text.iter().take(8000).any(|&c| c == 0) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(text);
    let all = words(&text);
    let mut out = Vec::new();
    for (i, word) in all.iter().enumerate() {
        if word.text != "installed" {
            continue;
        }
        let after = if word.ends_clause() {
            &[]
        } else {
            clause(&all, i + 1, NEAR + 3)
        };
        let version_next = after.first().is_some_and(|w| is_version(&w.text))
            || (after.first().is_some_and(|w| w.text == "perfy")
                && after.get(1).is_some_and(|w| is_version(&w.text)));
        // The words before, back to the end of the clause before this one.
        let start = (i.saturating_sub(NEAR)..i)
            .rev()
            .find(|&k| all.get(k).is_none_or(Word::ends_clause))
            .map_or(i.saturating_sub(NEAR), |k| k + 1);
        let before = all.get(start..i).unwrap_or_default();
        let version_before = before.iter().any(|w| is_version(&w.text));
        let registered = before.last().is_some_and(|w| w.text == "as") && version_before;
        let dated = after.iter().any(|w| is_date(&w.text));
        let version_after = after.iter().any(|w| is_version(&w.text));
        let directly_on_it = after.first().is_some_and(|w| w.text == "on")
            && on_the_development_pc(after.get(..4).unwrap_or(after));
        if version_next
            || registered
            || directly_on_it
            || (dated && (version_before || version_after))
        {
            out.push(word.line);
        }
    }
    out.dedup();
    out
}

/// The problem of `what` (a path, or "the commit message") when [`lines`] finds any; never the text itself.
pub fn problem(what: &str, text: &[u8]) -> Option<String> {
    let found = lines(text);
    if found.is_empty() {
        return None;
    }
    let shown: Vec<String> = found.iter().take(10).map(ToString::to_string).collect();
    let more = if found.len() > 10 {
        format!(" and {} more", found.len() - 10)
    } else {
        String::new()
    };
    Some(format!(
        "{what} records an installation on the owner's PC (AGENTS.md section 8) on line {}{more}",
        shown.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The examples are assembled at run time, so that this file holds no record itself.
    fn filled(pattern: &str) -> String {
        pattern
            .replace("{i}", &["insta", "lled"].concat())
            .replace("{pc}", &["development", " PC"].concat())
    }

    #[test]
    fn records_of_an_install_are_found() {
        for pattern in [
            "on the {i} 0.3.135 the page showed nothing",
            "Live audit of the {i} Perfy `0.1.352` (1fac191)",
            "| M3b | {i} 0.3.485 (2026-12-29) |",
            "0.2.963 {i} 2026-11-20 at 16:45Z",
            "0.3.485, {i} since 2026-12-29, holds it",
            "0.4.24+b96d67a was {i} on 2027-01-01",
            "the release {i} on 2026-10-16 is 0.1.361",
            "92 RELEASE Register 0.4.24 as {i} and published",
            "a compiler was {i} on the {pc} last week",
        ] {
            assert_eq!(lines(filled(pattern).as_bytes()), vec![1], "{pattern}");
        }
    }

    #[test]
    fn a_record_that_runs_over_a_line_end_is_found() {
        let text = filled("/// as measured on the {i}\n/// 0.1.361 with its service\n");
        assert_eq!(lines(text.as_bytes()), vec![1]);
    }

    #[test]
    fn the_setup_the_service_and_the_sandbox_runs_are_not_records() {
        for pattern in [
            "Perfy is {i} for every user of the PC.",
            "over an {i} version its service did not start",
            "| 0.3.485 to 0.4.900, both services {i} | exit 1603, as expected on 2027-01-01 |",
            "| 0.3.485 | {i} by an administrator, 2027-01-01 |",
            "WiX 7.0.1 {i} 2026-11-19",
            "The {i} service keeps running. 0.4.24 was built on 2027-01-01",
        ] {
            assert!(lines(filled(pattern).as_bytes()).is_empty(), "{pattern}");
        }
    }

    #[test]
    fn the_problem_names_lines_never_the_text_and_binary_is_skipped() {
        let text = filled("a\nb\nthe {i} 0.4.24 and a secret\n");
        let p = problem("docs/x.md", text.as_bytes()).unwrap_or_default();
        assert!(
            p.starts_with("docs/x.md records an installation") && p.ends_with("on line 3"),
            "{p}"
        );
        assert!(!p.contains("secret"), "{p}");
        let mut binary = text.into_bytes();
        binary.insert(0, 0);
        assert_eq!(problem("x.bin", &binary), None);
    }
}
