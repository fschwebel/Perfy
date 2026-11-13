//! Records of the exchange between the owner and the coding agents in published text (item 240).
//!
//! Commit messages, documents, code comments and scripts describe the work, never the conversation that led to it
//! (docs/dev/conventions.md section 1). The leak check refuses the shape such records take most often: the word
//! "user" (or "user's") followed on the same line, within [`WINDOW`] bytes, by a date `20YY-MM-DD`, with between
//! them nothing but a comma, a colon or an opening parenthesis, or a word of [`WORDS`] ("chose", "request",
//! "decision" and the like). Examples of what it finds: a source cell "User, <date>", "the user, <date>: <quote>",
//! "the user's request of <date>", "kept by the user's decision of <date>".
//!
//! Undated phrases ("the user chose option B") are not refused: the same words describe what a person using Perfy
//! does ("what the user chose on a CPU chart"), and only the date tells a record of the exchange apart. "user"
//! inside a longer word ("users", "username", "user-writable") is not the word.

/// How far after "user" the date may be, in bytes, on the same line.
const WINDOW: usize = 60;

/// Words that, between "user" and a date, make the phrase a record of the exchange.
const WORDS: [&str; 29] = [
    "chose",
    "choose",
    "asked",
    "picked",
    "approved",
    "requested",
    "reported",
    "decided",
    "wanted",
    "said",
    "confirmed",
    "agreed",
    "answered",
    "replied",
    "preferred",
    "request",
    "choice",
    "decision",
    "report",
    "question",
    "answer",
    "pick",
    "call",
    "review",
    "words",
    "feedback",
    "input",
    "rule",
    "approval",
];

/// True if `b` holds a date `20YY-MM-DD` at `at`.
fn date_at(b: &[u8], at: usize) -> bool {
    let Some(d) = b.get(at..at + 10) else {
        return false;
    };
    d.starts_with(b"20")
        && d.iter().enumerate().all(|(i, &c)| {
            if i == 4 || i == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

/// True if `line` holds a dated record of the exchange (see the module comment).
fn records_exchange(line: &[u8]) -> bool {
    let low = line.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = low
        .get(from..)
        .and_then(|rest| rest.windows(4).position(|w| w == b"user"))
    {
        let start = from + pos;
        let end = start + 4;
        from = end;
        let before_ok = start == 0 || low.get(start - 1).is_none_or(|&c| !word_byte(c));
        let after_ok = low.get(end).is_none_or(|&c| !word_byte(c));
        if !before_ok || !after_ok {
            continue;
        }
        let window = &low[end..low.len().min(end + WINDOW)];
        let Some(date) = (0..window.len()).find(|&i| date_at(window, i)) else {
            continue;
        };
        let between = &window[..date];
        let trimmed = between.trim_ascii();
        if matches!(trimmed, b"" | b"," | b":" | b"(") {
            return true;
        }
        let has_word = between
            .split(|c| !c.is_ascii_alphabetic())
            .any(|w| WORDS.iter().any(|k| k.as_bytes() == w));
        if has_word {
            return true;
        }
    }
    false
}

/// The 1-based numbers of the lines of `text` that hold a dated record of the exchange. A text with a NUL byte in
/// its first 8000 bytes is binary and has none.
pub fn lines(text: &[u8]) -> Vec<usize> {
    if text.iter().take(8000).any(|&c| c == 0) {
        return Vec::new();
    }
    text.split(|&c| c == b'\n')
        .enumerate()
        .filter(|(_, line)| records_exchange(line))
        .map(|(i, _)| i + 1)
        .collect()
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
        "{what} records the exchange with the owner (a dated \"user\" phrase, conventions.md section 1) on line {}{more}",
        shown.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The examples are assembled at run time, so that this file holds no record itself.
    fn u(rest: &str) -> String {
        format!("{}{rest}", "us".to_owned() + "er")
    }

    #[test]
    fn dated_records_of_the_exchange_are_found() {
        for text in [
            format!("| DEC-1 | 2026-10-03 | x | y | {} |", u(", 2026-10-13")),
            format!("Origin: the {}: \"how can we\"", u(", 2026-11-12")),
            format!(
                "Status: design (the {}'s request of 2026-10-15)",
                "us".to_owned() + "er"
            ),
            format!(
                "kept by the {}'s decision of 2026-10-15",
                "us".to_owned() + "er"
            ),
            format!("Item 6 decided (DEC-86, {}", u(", 2026-10-04; replaced")),
            format!(
                "scope ({} decision 2026-11-12; 2020+ before)",
                "us".to_owned() + "er"
            ),
        ] {
            assert_eq!(lines(text.as_bytes()), vec![1], "{text}");
        }
    }

    #[test]
    fn product_wording_and_undated_phrases_are_not_records() {
        for text in [
            format!(
                "/// What the {} chose on a CPU chart",
                "us".to_owned() + "er"
            ),
            format!(
                "/// A rate as the {} reads it, in MB/s (SI): \"480 MB/s\"",
                "us".to_owned() + "er"
            ),
            format!(
                "a {}-writable PATH directory. Decided by DEC-186 (2026-11-08)",
                "us".to_owned() + "er"
            ),
            format!("the {}s chose 2026-11-08", "us".to_owned() + "er"),
            format!("{}name, 2026-11-08", "us".to_owned() + "er"),
            format!(
                "the {} picks a range; the store keeps it (2026-11-08 onwards)",
                "us".to_owned() + "er"
            ),
        ] {
            assert!(lines(text.as_bytes()).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_date_beyond_the_window_or_on_the_next_line_does_not_count() {
        let far = format!(
            "the {} chose{} 2026-11-08",
            "us".to_owned() + "er",
            " x".repeat(WINDOW)
        );
        assert!(lines(far.as_bytes()).is_empty());
        let next = format!("the {} chose\n2026-11-08", "us".to_owned() + "er");
        assert!(lines(next.as_bytes()).is_empty());
    }

    #[test]
    fn the_problem_names_lines_never_the_text_and_binary_is_skipped() {
        let text = format!("a\nb\nthe {}\n", u(", 2026-11-12: \"secret words\""));
        let p = problem("docs/x.md", text.as_bytes()).unwrap_or_default();
        assert!(
            p.starts_with("docs/x.md records the exchange") && p.ends_with("on line 3"),
            "{p}"
        );
        assert!(!p.contains("secret"), "{p}");
        let mut binary = text.into_bytes();
        binary.insert(0, 0);
        assert_eq!(problem("x.bin", &binary), None);
    }
}
