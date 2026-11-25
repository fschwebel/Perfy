//! Scrubbing and checking of hardware reports (`perfy report --hardware`, formats 1 and 2) before a tester's report becomes
//! a fixture (compatibility.md §5, conventions.md §4).
//!
//! A tester's identifiers are not this machine's, so [`crate::leak::scrub_bytes`] finds none of them. These rules
//! find them by their shape, in plain text and in the Markdown-escaped form that the report writes
//! (`perfy_model::sanitize::markdown`: `\{ \}`, `\\`, `\_`, the defanged at-sign `\[@\]`). Each match becomes the
//! placeholder of its class, written as the report writes its own placeholders, so a scrubbed report reads like one
//! that the tester's Perfy redacted:
//!
//! | Class | Matches | Placeholder |
//! |---|---|---|
//! | `profile` | `<root>\Users\<name>` with `\`, `\\` or `/` as separators, the root a drive or one that perfy's redactor knows (NT device, UNC share, long UNC, MUP and volume forms); the name runs through apostrophes and up to three spaces; `Public`, `Default`, placeholders and `%VARIABLES%` stay | `%USERPROFILE%` |
//! | `email` | an e-mail address with the at-sign as `@`, `[@]` or `\[@\]`; its local part may hold non-ASCII characters, its domain may not | `\<email\>` |
//! | `uuid` | 8-4-4-4-12 hexadecimal digits, bare, in braces or in escaped braces | `\<uuid\>` |
//! | `mac` | a run of six to eight pairs of hexadecimal digits with one kind of separator, `:` or `-` (EUI-48, EUI-64) | `\<mac\>` |
//! | `sid` | `S-1-` and at least four numbers (account SIDs `S-1-5-21-...`, `S-1-12-1-...`), not inside a word of ASCII letters and digits; `S-1-5-18` and `S-1-5-32-544` stay | `\<sid\>` |
//! | `computer` | a Windows default computer name, not inside a word of ASCII letters and digits: `DESKTOP-` or `LAPTOP-` and 7 or 8 letters or digits, all in upper case or all in lower case with a digit | `\<computer-name\>` |
//! | `serial` | the serial part of a disk entity key (`disk/<model>/<serial>`), and the value of a list item at any depth or of a two-cell table row whose name says serial number, S/N, asset tag or service tag (not a serial port or a count) | `\<serial\>` |
//!
//! Each rule scans the whole line, and matches of several rules that overlap are replaced together by one
//! placeholder (the first rule's in this table), so that no match cuts another: every byte that a rule matches is
//! replaced. A text that is not a hardware report of format 1 or 2, or a report written with `--no-redact`, is refused:
//! its writer did not redact it, and no pattern finds free text such as a person's name. So is a report with a part
//! that its writer did not write ([`refusal`]): a raw control or invisible character, which the writer escapes
//! (text appended in UTF-16 holds U+0000), or a second report's title, format or redaction line. A placeholder can
//! let a neighbour match that its text kept from matching, so the scrub runs until nothing matches (at most
//! [`MAX_PASSES`] passes) and its result passes [`check_report`]. The scanners are byte loops with bounded
//! look-ahead: a hostile report costs linear time and cannot panic.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

/// The first line of a hardware report.
pub const TITLE: &str = "# Perfy hardware report";
/// The header line naming the format that `perfy report --hardware` writes now: format 2 (DEC-248), which adds the
/// readings, the inventory families `battery`, `os`, `sleep`, `platform` and `usb`, the versions of vendor files and
/// the broker's chip IDs.
pub const FORMAT_LINE: &str = "- Report: hardware, format 2";
/// The header line of format 1, which this module still reads: a tester's report from an older Perfy is scrubbed by
/// the same rules, for every rule scans whole lines and format 2 only adds parts.
pub const FORMAT_LINE_1: &str = "- Report: hardware, format 1";
const FORMAT_PREFIX: &str = "- Report:";
const REDACTION_PREFIX: &str = "- Redaction:";

/// An identifier class: its name in messages and its placeholder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Class {
    pub name: &'static str,
    pub placeholder: &'static str,
}

pub const PROFILE: Class = Class {
    name: "profile",
    placeholder: "%USERPROFILE%",
};
pub const EMAIL: Class = Class {
    name: "email",
    placeholder: r"\<email\>",
};
pub const UUID: Class = Class {
    name: "uuid",
    placeholder: r"\<uuid\>",
};
pub const MAC: Class = Class {
    name: "mac",
    placeholder: r"\<mac\>",
};
pub const SID: Class = Class {
    name: "sid",
    placeholder: r"\<sid\>",
};
pub const COMPUTER: Class = Class {
    name: "computer",
    placeholder: r"\<computer-name\>",
};
pub const SERIAL: Class = Class {
    name: "serial",
    placeholder: r"\<serial\>",
};

/// Every class, in the order of the counts that `cargo xtask scrub --report` prints.
pub const CLASSES: [Class; 7] = [PROFILE, EMAIL, UUID, MAC, SID, COMPUTER, SERIAL];

/// A scanner: at byte `i` of a line, with the bytes before `i` since the line's start or the scanner's previous
/// match (`before`), the range of a match (which may start after `i`).
type Scanner = fn(&[u8], usize, &[u8]) -> Option<(usize, usize)>;

/// The rules. Each scans the whole line; where matches of several rules overlap, one placeholder replaces them
/// all, the placeholder of the rule that comes first here (after the value of a serial-number item).
const RULES: [(Class, Scanner); 7] = [
    (PROFILE, profile),
    (EMAIL, email),
    (UUID, uuid),
    (MAC, mac),
    (SID, sid),
    (COMPUTER, computer),
    (SERIAL, disk_serial),
];

/// Most passes of the scrub. A pass finds only text that a placeholder of the pass before completed.
pub const MAX_PASSES: usize = 8;
/// Most units of an e-mail local part (RFC 5321: 64 octets).
const MAX_LOCAL: usize = 64;
/// Most bytes of an e-mail domain.
const MAX_DOMAIN: usize = 255;
/// Most bytes of a profile folder name that are replaced at once.
const MAX_NAME: usize = 256;
/// Most spaces a profile folder name may hold, as in perfy's redactor (which takes them only when a separator or the
/// opening quote ends the name; [`name_end`] takes them in any case).
const MAX_NAME_SPACES: usize = 3;
/// Most bytes of one entity-key part.
const MAX_KEY_PART: usize = 512;
/// Most digits of one SID number (a 48-bit authority has 15).
const MAX_SID_DIGITS: usize = 20;
/// Most pairs counted in a run of hexadecimal pairs; a longer run is not an address.
const MAX_PAIRS: usize = 8;
/// Most bytes of the name of a list item (`- <name>: <value>`).
const MAX_ITEM_NAME: usize = 64;
/// The characters that `perfy_model::sanitize::markdown` writes with a backslash before them.
const MD_SPECIALS: &[u8] = b"\\`*_[]()<>!#|~{}&$";

fn byte(b: &[u8], i: usize) -> Option<u8> {
    b.get(i).copied()
}

/// The `k`-th byte before the end of `before` (1: the last one).
fn back(before: &[u8], k: usize) -> Option<u8> {
    before
        .len()
        .checked_sub(k)
        .and_then(|p| before.get(p))
        .copied()
}

fn starts(b: &[u8], i: usize, prefix: &[u8]) -> bool {
    b.get(i..).is_some_and(|r| r.starts_with(prefix))
}

fn starts_ci(b: &[u8], i: usize, prefix: &[u8]) -> bool {
    b.get(i..i.saturating_add(prefix.len()))
        .is_some_and(|r| r.eq_ignore_ascii_case(prefix))
}

/// Whether `n` hexadecimal digits start at `i`.
fn hex_at(b: &[u8], i: usize, n: usize) -> bool {
    b.get(i..i.saturating_add(n))
        .is_some_and(|r| r.len() == n && r.iter().all(u8::is_ascii_hexdigit))
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

/// Whether a byte continues a word that a match must not start or end inside: an ASCII letter or digit. Perfy's
/// redactor also counts `_` and non-ASCII characters as word characters; the scrub does not, so that
/// `DESKTOP-K3J5L8M_backup` and `«S-1-5-21-...»` are found (N4-TLS-07): a placeholder too many costs nothing in a
/// fixture.
fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}

/// Why `text` is refused, in this order: its first line is not the title; it holds a raw character that the
/// report's writer escapes ([`raw_character`]); its header is not that of a redacted report of format 1 or 2
/// ([`header_problem`]); a second report's header line follows ([`second_report`]). `None` for a text that this
/// module scrubs. The messages name what is expected, a line and a code point, never what the text holds.
pub fn refusal(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.split('\n').next().map(str::trim_end) != Some(TITLE) {
        return Some(format!(
            "not a Perfy hardware report: the first line is not \"{TITLE}\""
        ));
    }
    raw_character(text)
        .or_else(|| header_problem(text))
        .or_else(|| second_report(text))
}

/// Why the header of a text whose first line is the title (the lines before the first section) is not that of a
/// redacted report of format 1 or 2: its format line and its redaction line.
fn header_problem(text: &str) -> Option<String> {
    let head: Vec<&str> = text
        .split('\n')
        .map(str::trim_end)
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .collect();
    let formats: Vec<&str> = head
        .iter()
        .copied()
        .filter(|l| l.starts_with(FORMAT_PREFIX))
        .collect();
    match formats.as_slice() {
        [] => {
            return Some(format!(
                "the format line is missing: a hardware report says \"{FORMAT_LINE}\""
            ));
        }
        [one] if *one == FORMAT_LINE || *one == FORMAT_LINE_1 => {}
        [_] => {
            return Some(format!(
                "unknown report format: this check reads \"{FORMAT_LINE_1}\" and \"{FORMAT_LINE}\" only"
            ));
        }
        _ => return Some("more than one format line".to_owned()),
    }
    let redactions: Vec<&str> = head
        .iter()
        .copied()
        .filter(|l| l.starts_with(REDACTION_PREFIX))
        .collect();
    match redactions.as_slice() {
        [] => Some("the redaction line is missing (\"- Redaction: on (...)\")".to_owned()),
        [one] if one.starts_with("- Redaction: off") => Some(
            "the report was written with --no-redact (\"- Redaction: off\") and may hold any identifier: \
             it is refused; ask the tester for a redacted report"
                .to_owned(),
        ),
        [one] if *one == "- Redaction: on" || one.starts_with("- Redaction: on (") => None,
        [_] => Some(
            "unknown redaction line: a redacted report says \"- Redaction: on (...)\"".to_owned(),
        ),
        _ => Some("more than one redaction line".to_owned()),
    }
}

/// The first raw character of `text` (after a byte order mark) that the report's writer escapes as `\u{..}`
/// ([`escaped_by_writer`]), so that the text was changed after it was written and the rules may not read it
/// (N4-TLS-01): UTF-16 text read as UTF-8 holds U+0000 after each ASCII character (Windows PowerShell 5.1 `>>`
/// appends it so), an escape sequence can hide text in a console, a bidirectional control reorders it. A line end
/// (LF, or CR LF) is the writer's or an editor's.
fn raw_character(text: &str) -> Option<String> {
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let line = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        if let Some(c) = line.chars().find(|&c| escaped_by_writer(c)) {
            return Some(format!(
                "line {}: a raw U+{:04X} character, which the report's writer escapes (UTF-16 text holds \
                 U+0000): the text was changed after it was written, so it is refused",
                n.saturating_add(1),
                u32::from(c)
            ));
        }
    }
    None
}

/// The first title, format or redaction line of a second report in `text` (N4-TLS-01): a title after the first
/// line, or a format or redaction line below the header. A report appended to another one may have been written
/// with `--no-redact`, and the header check reads the first header only.
fn second_report(text: &str) -> Option<String> {
    let mut in_header = true;
    for (n, line) in text.split('\n').enumerate().skip(1) {
        let line = line.trim_end();
        in_header = in_header && !line.starts_with("## ");
        let header_line = line == TITLE
            || (!in_header
                && (line.starts_with(FORMAT_PREFIX) || line.starts_with(REDACTION_PREFIX)));
        if header_line {
            return Some(format!(
                "line {}: a second report's title, format or redaction line, and the second report may have \
                 been written with --no-redact: it is refused; scrub each report as a file of its own",
                n.saturating_add(1)
            ));
        }
    }
    None
}

/// Whether the report's writer escapes `c` as `\u{..}`, so that a report never holds it raw: controls, the line and
/// paragraph separators, bidirectional and other format characters, default-ignorable code points and
/// noncharacters. The code points of `perfy_model::sanitize::needs_escape`, which xtask cannot call (it has no
/// dependency); a test keeps the two lists equal.
fn escaped_by_writer(c: char) -> bool {
    let u = u32::from(c);
    c.is_control()
        || matches!(
            u,
            0x00AD
                | 0x034F
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x115F..=0x1160
                | 0x17B4..=0x17B5
                | 0x180B..=0x180F
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x206F
                | 0x3164
                | 0xFDD0..=0xFDEF
                | 0xFE00..=0xFE0F
                | 0xFEFF
                | 0xFFA0
                | 0xFFF0..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0000..=0xE0FFF
        )
        || u & 0xFFFE == 0xFFFE
}

/// Per replacement, its line (from 1) and class name.
pub type Replaced = Vec<(usize, &'static str)>;

/// The scrubbed report and its replacements. Err when `text` is refused ([`refusal`]).
pub fn scrub_report(text: &str) -> Result<(String, Replaced), String> {
    match refusal(text) {
        Some(problem) => Err(problem),
        None => Ok(scrub_text(text)),
    }
}

/// The problems of a report: why it is refused ([`refusal`]), then each line that holds an identifier, as
/// `line <n>: <class>`, never the value.
pub fn check_report(text: &str) -> Vec<String> {
    refusal(text)
        .into_iter()
        .chain(identifier_problems(text))
        .collect()
}

/// `text` scrubbed until no rule matches (at most [`MAX_PASSES`] passes), and the line and class of each
/// replacement, in line order.
fn scrub_text(text: &str) -> (String, Replaced) {
    let mut out = text.to_owned();
    let mut replaced = Vec::new();
    for _ in 0..MAX_PASSES {
        let (next, hits) = scrub_pass(&out);
        if hits.is_empty() {
            break;
        }
        replaced.extend(hits);
        out = next;
    }
    replaced.sort_by_key(|(line, _)| *line);
    (out, replaced)
}

/// `line <n>: <class>` for each class found on each line, in the order of the matches.
fn identifier_problems(text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (n, line) in text.split('\n').enumerate() {
        let mut classes: Vec<&str> = Vec::new();
        for span in line_spans(line.as_bytes()) {
            for class in span.classes {
                if !classes.contains(&class.name) {
                    classes.push(class.name);
                }
            }
        }
        for class in classes {
            problems.push(format!("line {}: {class}", n.saturating_add(1)));
        }
    }
    problems
}

/// One pass: `text` with every span replaced, and the line and each class of each span.
fn scrub_pass(text: &str) -> (String, Replaced) {
    let mut out = String::with_capacity(text.len());
    let mut hits = Vec::new();
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        let mut last = 0usize;
        for span in line_spans(line.as_bytes()) {
            // Matches start and end at ASCII bytes or at the line's end, so these are character boundaries.
            if let (Some(before), Some(_)) =
                (line.get(last..span.start), line.get(span.start..span.end))
            {
                out.push_str(before);
                out.push_str(span.placeholder);
                last = span.end;
                hits.extend(span.classes.iter().map(|c| (n.saturating_add(1), c.name)));
            }
        }
        out.push_str(line.get(last..).unwrap_or_default());
    }
    (out, hits)
}

/// A range of a line that one placeholder replaces: the matches of one or more rules that overlap.
struct Span {
    start: usize,
    end: usize,
    /// The rank of the rule whose placeholder it takes (0: the value of a serial-number item).
    rank: usize,
    placeholder: &'static str,
    /// The classes of its matches, in the order they start, each once.
    classes: Vec<Class>,
}

/// The identifiers of one line, in order and without overlap: the value of a serial-number item and the matches
/// of every rule of [`RULES`], each rule over the whole line, so that no rule's match cuts another's (a path's
/// name does not hide the `disk/` of a key after it); matches that overlap become one span.
fn line_spans(line: &[u8]) -> Vec<Span> {
    let mut found: Vec<(usize, usize, usize, Class)> = named_serial(line)
        .map(|(start, end)| (start, end, 0, SERIAL))
        .into_iter()
        .collect();
    let has_at = line.contains(&b'@');
    for (rank, (class, scanner)) in RULES.into_iter().enumerate() {
        if class == EMAIL && !has_at {
            continue;
        }
        for (start, end) in scan(line, scanner) {
            found.push((start, end, rank.saturating_add(1), class));
        }
    }
    found.sort_by_key(|&(start, _, rank, _)| (start, rank));
    let mut spans: Vec<Span> = Vec::new();
    for (start, end, rank, class) in found {
        match spans.last_mut() {
            Some(last) if start < last.end => {
                last.end = last.end.max(end);
                if rank < last.rank {
                    last.rank = rank;
                    last.placeholder = class.placeholder;
                }
                if !last.classes.contains(&class) {
                    last.classes.push(class);
                }
            }
            _ => spans.push(Span {
                start,
                end,
                rank,
                placeholder: class.placeholder,
                classes: vec![class],
            }),
        }
    }
    spans
}

/// The matches of one scanner over a line, left to right and without overlap; the scanner sees the bytes since
/// the line's start or its own previous match.
fn scan(line: &[u8], scanner: Scanner) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut from = 0usize;
    let mut i = 0usize;
    while i < line.len() {
        let before = line.get(from..i).unwrap_or_default();
        match scanner(line, i, before) {
            Some((start, end)) if start >= i && end > start => {
                found.push((start, end));
                i = end;
                from = end;
            }
            _ => i = i.saturating_add(1),
        }
    }
    found
}

/// A UUID or GUID at `i`: 8-4-4-4-12 hexadecimal digits, bare (not right after a hexadecimal digit), in braces or
/// in escaped braces (`\{ \}`).
fn uuid(b: &[u8], i: usize, before: &[u8]) -> Option<(usize, usize)> {
    let (open, close): (usize, &[u8]) = if starts(b, i, br"\{") {
        (2, br"\}")
    } else if starts(b, i, b"{") {
        (1, b"}")
    } else if back(before, 1).is_some_and(is_hex) {
        return None;
    } else {
        (0, b"")
    };
    let mut j = i.checked_add(open)?;
    for (n, len) in [8usize, 4, 4, 4, 12].into_iter().enumerate() {
        if !hex_at(b, j, len) {
            return None;
        }
        j = j.checked_add(len)?;
        if n < 4 {
            if byte(b, j) != Some(b'-') {
                return None;
            }
            j = j.checked_add(1)?;
        }
    }
    if byte(b, j).is_some_and(is_hex) {
        return None;
    }
    if open > 0 {
        if !starts(b, j, close) {
            return None;
        }
        j = j.checked_add(close.len())?;
    }
    Some((i, j))
}

/// A MAC address at `i`: a whole run of six to eight pairs of hexadecimal digits with one kind of separator, `:`
/// or `-` (EUI-48 or EUI-64). A pair inside a longer run does not start one, and a run of more pairs (a
/// fingerprint) is none, so a scrubbed text has no run left that a next pass would cut.
fn mac(b: &[u8], i: usize, before: &[u8]) -> Option<(usize, usize)> {
    if back(before, 1).is_some_and(is_hex) || !hex_at(b, i, 2) {
        return None;
    }
    let sep = byte(b, i.checked_add(2)?)?;
    if sep != b':' && sep != b'-' {
        return None;
    }
    let inside = back(before, 1) == Some(sep)
        && back(before, 2).is_some_and(is_hex)
        && back(before, 3).is_some_and(is_hex);
    if inside {
        return None;
    }
    let mut pairs = 1usize;
    let mut j = i.checked_add(2)?;
    while pairs <= MAX_PAIRS
        && byte(b, j) == Some(sep)
        && hex_at(b, j.checked_add(1)?, 2)
        && !hex_at(b, j.checked_add(3)?, 1)
    {
        pairs = pairs.saturating_add(1);
        j = j.checked_add(3)?;
    }
    (6..=MAX_PAIRS).contains(&pairs).then_some((i, j))
}

/// The number of ASCII digits at `i`, counting at most `max`.
fn digits(b: &[u8], i: usize, max: usize) -> usize {
    b.get(i..).map_or(0, |r| {
        r.iter()
            .take(max)
            .take_while(|c| c.is_ascii_digit())
            .count()
    })
}

/// An account SID at `i`, not inside a word ([`is_word`]): `S-1-` and at least four numbers separated by `-`
/// (`S-1-5-21-...`, `S-1-12-1-...`); well-known SIDs with fewer (`S-1-5-18`, `S-1-5-32-544`) stay, as in perfy's
/// `cli::redact`. `_` and non-ASCII characters end it (the registry's `S-1-5-21-...-1001_Classes`, N4-TLS-07).
fn sid(b: &[u8], i: usize, before: &[u8]) -> Option<(usize, usize)> {
    if back(before, 1).is_some_and(is_word) || !(starts(b, i, b"S-1-") || starts(b, i, b"s-1-")) {
        return None;
    }
    let mut j = i.checked_add(4)?;
    let mut numbers = 0usize;
    loop {
        let d = digits(b, j, MAX_SID_DIGITS.saturating_add(1));
        if d == 0 || d > MAX_SID_DIGITS {
            return None;
        }
        numbers = numbers.saturating_add(1);
        j = j.checked_add(d)?;
        if byte(b, j) == Some(b'-')
            && byte(b, j.checked_add(1)?).is_some_and(|c| c.is_ascii_digit())
        {
            j = j.checked_add(1)?;
        } else {
            break;
        }
    }
    let ends = byte(b, j).is_none_or(|c| !is_word(c));
    (numbers >= 4 && ends).then_some((i, j))
}

/// The length of an e-mail local-part unit at `i`: a letter, digit or one of `._%+-`, a whole non-ASCII character
/// (RFC 6531 local parts: `jérôme.dupont`, N4-TLS-07), or a backslash and a character that Markdown escapes and an
/// address may hold (`\_`). A byte inside a character starts no unit, so a match starts at a character boundary.
fn local_unit(b: &[u8], i: usize) -> Option<usize> {
    let c = byte(b, i)?;
    if c.is_ascii_alphanumeric() || b"._%+-".contains(&c) {
        return Some(1);
    }
    if c >= 0xC0 {
        let tail = b.get(i.saturating_add(1)..).map_or(0, |r| {
            r.iter()
                .take(3)
                .take_while(|x| (0x80..0xC0).contains(*x))
                .count()
        });
        return Some(tail.saturating_add(1));
    }
    let escaped = byte(b, i.checked_add(1)?)?;
    (c == b'\\' && b"`*_!#|~{}&$".contains(&escaped)).then_some(2)
}

/// The length of an at-sign at `i`: `@`, or its defanged forms `[@]` and `\[@\]`.
fn at_sign(b: &[u8], i: usize) -> Option<usize> {
    [b"@".as_slice(), b"[@]", br"\[@\]"]
        .into_iter()
        .find(|s| starts(b, i, s))
        .map(<[u8]>::len)
}

/// An e-mail address at `i`: a local part, an at-sign and a domain. The leftmost start wins, so a local part is
/// taken whole (up to [`MAX_LOCAL`] units), with the non-ASCII characters in it.
fn email(b: &[u8], i: usize, _before: &[u8]) -> Option<(usize, usize)> {
    let mut j = i;
    let mut units = 0usize;
    while units < MAX_LOCAL {
        let Some(n) = local_unit(b, j) else { break };
        j = j.checked_add(n)?;
        units = units.saturating_add(1);
    }
    if units == 0 {
        return None;
    }
    let at = at_sign(b, j)?;
    Some((i, domain_end(b, j.checked_add(at)?)?))
}

/// The end of a domain at `i`: labels of letters, digits and `-` separated by dots (`.`, or the defanged `[.]` and
/// `\[.\]`), at least one dot, a last label of two letters or more; a dot that ends it ends the sentence.
fn domain_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    let mut dots: Vec<(usize, usize)> = Vec::new();
    while j.saturating_sub(i) < MAX_DOMAIN {
        let Some(c) = byte(b, j) else { break };
        if c.is_ascii_alphanumeric() || c == b'-' {
            j = j.saturating_add(1);
            continue;
        }
        let Some(dot) = [b".".as_slice(), b"[.]", br"\[.\]"]
            .into_iter()
            .find(|d| starts(b, j, d))
            .map(<[u8]>::len)
        else {
            break;
        };
        let end = j.saturating_add(dot);
        dots.push((j, end));
        j = end;
    }
    while let Some(&(start, end)) = dots.last() {
        if end != j {
            break;
        }
        j = start;
        dots.pop();
    }
    let &(first_dot, _) = dots.first()?;
    let &(_, last_label) = dots.last()?;
    let tld = b.get(last_label..j)?;
    let ok = first_dot > i && tld.len() >= 2 && tld.iter().all(u8::is_ascii_alphabetic);
    ok.then_some(j)
}

/// The length of a path separator at `i`: `/`, `\\` (escaped, or a doubled separator), or `\` alone when it does
/// not escape a Markdown special in escaped text.
fn separator(b: &[u8], i: usize, escaped: bool) -> Option<usize> {
    let next = byte(b, i.saturating_add(1));
    match byte(b, i)? {
        b'/' => Some(1),
        b'\\' if next == Some(b'\\') => Some(2),
        b'\\' if !escaped || !next.is_some_and(|c| MD_SPECIALS.contains(&c)) => Some(1),
        _ => None,
    }
}

/// The length of one separator of a path root at `i`: `/`, or `\` (written `\\` in escaped text).
fn root_separator(b: &[u8], i: usize, escaped: bool) -> Option<usize> {
    match byte(b, i)? {
        b'/' => Some(1),
        b'\\' if !escaped => Some(1),
        b'\\' if byte(b, i.saturating_add(1)) == Some(b'\\') => Some(2),
        _ => None,
    }
}

/// What a folder name meets at a byte.
enum Unit {
    /// Part of the name, this many bytes.
    Name(usize),
    Space,
    /// The end of the name: a separator, a quote, a bracket, another Markdown escape, the end of the line.
    Stop,
}

/// Whether the ASCII byte `c` may be part of a folder name (as perfy's `sanitize`: no separator, white space,
/// quote, bracket, wildcard or control character; [`unit`] reads an apostrophe).
fn name_byte(c: u8) -> bool {
    !(c.is_ascii_whitespace() || c.is_ascii_control() || b"\\/\"'`<>|:;,()[]{}*?".contains(&c))
}

/// Whether a character of a folder name other than an apostrophe starts at `i`.
fn name_char_at(b: &[u8], i: usize, escaped: bool) -> bool {
    match byte(b, i) {
        Some(b'\\') => {
            escaped && byte(b, i.saturating_add(1)).is_some_and(|e| b"_!#~&$".contains(&e))
        }
        Some(c) => c >= 0x80 || name_byte(c),
        None => false,
    }
}

/// What a folder name meets at `i`. In escaped text `\_`, `\!`, `\#`, `\~`, `\&` and `\$` are name characters. An
/// apostrophe followed by a name character is part of the name (`O'Brien`, N4-TLS-05); otherwise it ends the name,
/// as a closing quote does.
fn unit(b: &[u8], i: usize, escaped: bool) -> Unit {
    match byte(b, i) {
        Some(b' ') => Unit::Space,
        Some(b'\\') if name_char_at(b, i, escaped) => Unit::Name(2),
        Some(b'\'') if name_char_at(b, i.saturating_add(1), escaped) => Unit::Name(1),
        Some(_) if name_char_at(b, i, escaped) => Unit::Name(1),
        _ => Unit::Stop,
    }
}

/// Where a folder name that starts at `start` ends: through name characters and at most [`MAX_NAME_SPACES`]
/// spaces, after its last name character before a stop, the end of the line or one space more (N4-TLS-05). perfy's
/// redactor takes the spaces only when a separator or the opening quote ends the run (SG2-B1-F06), as the words
/// after a path in a log are the message; in a fixture, a word too many costs nothing, and a surname kept is a
/// leak. At most [`MAX_NAME`] bytes are taken.
fn name_end(b: &[u8], start: usize, escaped: bool) -> usize {
    let mut j = start;
    let mut end = start;
    let mut spaces = 0usize;
    while j.saturating_sub(start) < MAX_NAME {
        match unit(b, j, escaped) {
            Unit::Name(n) => {
                j = j.saturating_add(n);
                end = j;
            }
            // `C:\Users\ ` names no folder.
            Unit::Space if end > start && spaces < MAX_NAME_SPACES => {
                spaces = spaces.saturating_add(1);
                j = j.saturating_add(1);
            }
            Unit::Space | Unit::Stop => return end,
        }
    }
    // The bound, moved to the next character boundary.
    while byte(b, end).is_some_and(|c| (0x80..0xC0).contains(&c)) {
        end = end.saturating_add(1);
    }
    end
}

/// Whether a profile folder name is not a person's: a shared folder or an environment variable.
fn kept_name(name: &[u8]) -> bool {
    let lower = name.to_ascii_lowercase();
    let shared = [
        b"public".as_slice(),
        b"default",
        b"default user",
        b"all users",
    ];
    shared.contains(&lower.as_slice())
        || (lower.len() >= 3 && lower.starts_with(b"%") && lower.ends_with(b"%"))
}

/// The end of one non-empty path component at `i`: a volume, host or share name (name characters, no space). A run
/// of apostrophes that a name character or a root separator follows belongs to it (`it''s`, `share'\`), so the
/// root and the profile path under it are still found (N4-W2P-04; perfy's `sanitize::component_end` reads it the
/// same way, BC-19).
fn component_end(b: &[u8], i: usize, escaped: bool) -> Option<usize> {
    let mut j = i;
    while j.saturating_sub(i) < MAX_NAME {
        match unit(b, j, escaped) {
            Unit::Name(n) => j = j.saturating_add(n),
            Unit::Space | Unit::Stop => {
                let run = b
                    .get(j..)
                    .map_or(0, |r| r.iter().take_while(|&&c| c == b'\'').count());
                let after = j.saturating_add(run);
                if run > 0
                    && (name_char_at(b, after, escaped)
                        || root_separator(b, after, escaped).is_some())
                {
                    j = after;
                } else {
                    break;
                }
            }
        }
    }
    (j > i).then_some(j)
}

/// The end of `<GUID>}\` at `i` (the rest of a `Volume{<GUID>}\` root, `\}` and `\\` when escaped): hexadecimal
/// digits and dashes.
fn volume_end(b: &[u8], i: usize, escaped: bool) -> Option<usize> {
    let n = b.get(i..).map_or(0, |r| {
        r.iter()
            .take(MAX_KEY_PART)
            .take_while(|c| c.is_ascii_hexdigit() || **c == b'-')
            .count()
    });
    let close: &[u8] = if escaped { br"\}" } else { b"}" };
    let after = i.checked_add(n)?;
    if n == 0 || !starts(b, after, close) {
        return None;
    }
    let j = after.checked_add(close.len())?;
    j.checked_add(root_separator(b, j, escaped)?)
}

/// The end of a redirector component `;<letter>:<session>\` at `i` (as in `\Device\Mup\;Z:0..0\`).
fn redirector_end(b: &[u8], i: usize, escaped: bool) -> Option<usize> {
    if byte(b, i) != Some(b';') {
        return None;
    }
    let start = i.checked_add(1)?;
    let n = b.get(start..).map_or(0, |r| {
        r.iter()
            .take(MAX_KEY_PART)
            .take_while(|c| !(c.is_ascii_whitespace() || **c == b'\\' || **c == b'/'))
            .count()
    });
    let j = start.checked_add(n)?;
    j.checked_add(root_separator(b, j, escaped)?)
}

/// The end of a path root at `i` other than a drive ([`users_root`]), with each `\` written `\\` when `escaped`.
fn rooted(b: &[u8], i: usize, escaped: bool) -> Option<usize> {
    let sep = |at: usize| at.checked_add(root_separator(b, at, escaped)?);
    let word = |at: usize, w: &[u8]| starts_ci(b, at, w).then(|| at.saturating_add(w.len()));
    let part = |at: usize| component_end(b, at, escaped);
    // `<host>\<share>\`
    let share = |at: usize| sep(part(sep(part(at)?)?)?);
    let one = sep(i)?;
    // `\\?\` or `\??\`: a UNC share or a volume follows; a drive letter or a device is matched where it starts.
    let long = sep(one)
        .and_then(|q| word(q, b"?"))
        .and_then(sep)
        .or_else(|| word(one, b"??").and_then(sep));
    if let Some(rest) = long {
        if let Some(host) = word(rest, b"UNC").and_then(sep) {
            return share(host);
        }
        let open: &[u8] = if escaped { br"Volume\{" } else { b"Volume{" };
        return word(rest, open).and_then(|guid| volume_end(b, guid, escaped));
    }
    if let Some(volume) = word(one, b"Device").and_then(sep) {
        if let Some(mup) = word(volume, b"Mup").and_then(sep) {
            return share(redirector_end(b, mup, escaped).unwrap_or(mup));
        }
        return sep(part(volume)?);
    }
    // `\\.\` roots name a device.
    let host = sep(one)?;
    if byte(b, host) == Some(b'.') && root_separator(b, host.saturating_add(1), escaped).is_some() {
        return None;
    }
    share(host)
}

/// Where the `Users` folder of a path rooted at `i` starts, and whether the path is escaped text (its separators
/// are `\\` or `/`; in both, `\_` is an escaped name character, N4-TLS-03). The roots are those of perfy's
/// `sanitize::users_root_at` (SG3A-F04, SG3AR-F04, N4-TLS-02), in plain text and escaped (`\\` for `\`, `\{ \}`
/// for braces, `\$` in `C$`): `<drive>:\`, an NT device `\Device\<volume>\`, a UNC share `\\<host>\<share>\`,
/// `\\?\UNC\<host>\<share>\` and `\??\UNC\<host>\<share>\`, `\Device\Mup\[;<redirector>\]<host>\<share>\`, and
/// `\\?\Volume{<GUID>}\` and `\??\Volume{<GUID>}\`. `\\?\C:\` and `\??\C:\` match at the drive letter, and
/// `\\?\GLOBALROOT\Device\` at `\Device\`.
fn users_root(b: &[u8], i: usize) -> Option<(usize, bool)> {
    if byte(b, i)?.is_ascii_alphabetic() {
        if byte(b, i.checked_add(1)?)? != b':' {
            return None;
        }
        let s1 = i.checked_add(2)?;
        let escaped = starts(b, s1, br"\\") || byte(b, s1) == Some(b'/');
        return Some((s1.checked_add(separator(b, s1, escaped)?)?, escaped));
    }
    [true, false]
        .into_iter()
        .find_map(|escaped| Some((rooted(b, i, escaped)?, escaped)))
}

/// A user-profile folder at `i`: `<root>\Users\<name>` ([`users_root`]). A name that starts with a placeholder
/// (`<user>`, `\<user\>`) is empty, so it stays; so does a shared folder ([`kept_name`]): the whole name when a
/// separator follows it (`C:\Users\Public Jdoe\x` is a person's folder), else its first words, which other words
/// follow (`C:\Users\Public are shared`).
fn profile(b: &[u8], i: usize, _before: &[u8]) -> Option<(usize, usize)> {
    let (users, escaped) = users_root(b, i)?;
    if !starts_ci(b, users, b"Users") {
        return None;
    }
    let s2 = users.checked_add(5)?;
    let start = s2.checked_add(separator(b, s2, escaped)?)?;
    let end = name_end(b, start, escaped);
    let name = b.get(start..end)?;
    let kept = if separator(b, end, escaped).is_some() {
        kept_name(name)
    } else {
        name.iter()
            .enumerate()
            .filter(|&(_, &c)| c == b' ')
            .map(|(k, _)| k)
            .chain(std::iter::once(name.len()))
            .any(|k| name.get(..k).is_some_and(kept_name))
    };
    (!name.is_empty() && !kept).then_some((i, end))
}

/// A Windows default computer name at `i`, not inside a word ([`is_word`]): `DESKTOP-` or `LAPTOP-` and 7 or 8
/// letters or digits, all in upper case as Windows generates them, or all in lower case with a digit (a host name:
/// "laptop-specific" is a word). `_` and non-ASCII characters end it (`DESKTOP-K3J5L8M_backup`, N4-TLS-07); a name
/// in mixed case, or in lower case without a digit, is not found (conventions.md §4).
fn computer(b: &[u8], i: usize, before: &[u8]) -> Option<(usize, usize)> {
    if back(before, 1).is_some_and(is_word) {
        return None;
    }
    let prefix = [b"DESKTOP-".as_slice(), b"LAPTOP-"]
        .into_iter()
        .find(|p| starts_ci(b, i, p))?;
    let start = i.checked_add(prefix.len())?;
    // Counted up to 9, so a longer run of letters and digits is no name.
    let n = b.get(start..).map_or(0, |r| {
        r.iter()
            .take(9)
            .take_while(|c| c.is_ascii_alphanumeric())
            .count()
    });
    if n != 7 && n != 8 {
        return None;
    }
    let end = start.checked_add(n)?;
    let name = b.get(i..end)?;
    let random = b.get(start..end)?;
    let upper = !name.iter().any(u8::is_ascii_lowercase);
    let lower = !name.iter().any(u8::is_ascii_uppercase) && random.iter().any(u8::is_ascii_digit);
    (upper || lower).then_some((i, end))
}

/// The end of a non-empty entity-key part at `i` (`perfy_model::identity::escape_part`): letters, digits, `.-:`,
/// `%XX`, and `_&{}\`, plain or escaped (`\_`, `\\`).
fn key_part_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    while j.saturating_sub(i) < MAX_KEY_PART {
        let Some(c) = byte(b, j) else { break };
        let n = match c {
            b'%' if hex_at(b, j.saturating_add(1), 2) => 3,
            b'\\' if byte(b, j.saturating_add(1)).is_some_and(|e| b"_&{}\\".contains(&e)) => 2,
            c if c.is_ascii_alphanumeric() || b".-:_&{}".contains(&c) => 1,
            _ => break,
        };
        j = j.saturating_add(n);
    }
    (j > i).then_some(j)
}

/// The serial part of a disk entity key at `i` (`disk/<model>/<serial>`). The report prints no entity key, so one
/// comes from a writer's mistake or a hand-edited report.
fn disk_serial(b: &[u8], i: usize, before: &[u8]) -> Option<(usize, usize)> {
    if back(before, 1).is_some_and(is_word) || !starts(b, i, b"disk/") {
        return None;
    }
    let model_end = key_part_end(b, i.checked_add(5)?)?;
    if byte(b, model_end) != Some(b'/') {
        return None;
    }
    let serial = model_end.checked_add(1)?;
    Some((serial, key_part_end(b, serial)?))
}

/// Whether a list item's name or a table row's first cell says serial number, asset tag or service tag (`serial`,
/// `serial_number`, `SerialNumber`, `S/N`, `asset tag`, `Service Tag`); not `serialize`, nor a serial port or a
/// count (`serial_ports`, `serial count`, N4-TLS-04).
fn says_serial(name: &[u8]) -> bool {
    let lower: Vec<u8> = name
        .iter()
        .filter(|c| **c != b'\\')
        .map(u8::to_ascii_lowercase)
        .collect();
    // `<word>tag`, or `<word>` and `tag` with one of ` _-.` between them.
    let tag = |word: &[u8]| {
        lower.windows(word.len()).enumerate().any(|(at, w)| {
            let after = at.saturating_add(word.len());
            w == word
                && (starts(&lower, after, b"tag")
                    || (byte(&lower, after).is_some_and(|c| b" _-.".contains(&c))
                        && starts(&lower, after.saturating_add(1), b"tag")))
        })
    };
    let serial = lower.windows(6).enumerate().any(|(at, w)| {
        let after = at.saturating_add(6);
        let next = if byte(&lower, after).is_some_and(|c| b" _-.".contains(&c)) {
            after.saturating_add(1)
        } else {
            after
        };
        w == b"serial" && byte(&lower, after) != Some(b'i') && !starts(&lower, next, b"port")
    });
    let count = lower.windows(5).any(|w| w == b"count");
    let alnum = |p: Option<usize>| {
        p.and_then(|p| lower.get(p))
            .is_some_and(u8::is_ascii_alphanumeric)
    };
    let sn = lower.windows(3).enumerate().any(|(at, w)| {
        w == b"s/n" && !alnum(at.checked_sub(1)) && !alnum(Some(at.saturating_add(3)))
    });
    // A device instance ID can hold a serial number, a unique ID is one, and a product key licenses one installation
    // (`usb.0.instance_id`, `battery.0.unique_id`, `os.product_key`): a name that says so is an identifier too.
    let words: Vec<u8> = lower
        .iter()
        .map(|c| if b"_-.".contains(c) { b' ' } else { *c })
        .collect();
    let says = |phrase: &[u8]| words.windows(phrase.len()).any(|w| w == phrase);
    (serial && !count)
        || sn
        || tag(b"asset")
        || tag(b"service")
        || says(b"instance id")
        || says(b"unique id")
        || says(b"product key")
}

/// The second cell of a table row at `i` that has two cells (`| <name> | <value> |`) and whose first cell says
/// serial number ([`says_serial`]): its range, white space included. A `|` after a backslash is text (`\|`).
fn table_value(line: &[u8], i: usize) -> Option<(usize, usize)> {
    let bars: Vec<usize> = line
        .iter()
        .enumerate()
        .skip(i)
        .filter(|&(k, &c)| c == b'|' && back(line.get(..k).unwrap_or_default(), 1) != Some(b'\\'))
        .map(|(k, _)| k)
        .collect();
    let &[first, second, third] = bars.as_slice() else {
        return None;
    };
    let after = third.checked_add(1)?;
    if first != i || !line.get(after..)?.iter().all(u8::is_ascii_whitespace) {
        return None;
    }
    says_serial(line.get(first.checked_add(1)?..second)?).then_some((second.checked_add(1)?, third))
}

/// The value of a list item, at any depth, whose name says serial number, asset tag or service tag
/// (`- disk.0.serial: ...`, `  - Asset tag: ...`), or of a two-cell table row whose first cell says so
/// (`| Serial number | ... |`, N4-TLS-04). Perfy's reports hold no such item (the collector reads no serial
/// number), so one comes from a hand-edited report or another writer.
fn named_serial(line: &[u8]) -> Option<(usize, usize)> {
    let indent = line.iter().take_while(|c| **c == b' ').count();
    let rest = line.get(indent..)?;
    let (mut start, mut end) = match rest.strip_prefix(b"- ") {
        Some(item) => {
            let colon = item
                .windows(2)
                .take(MAX_ITEM_NAME)
                .position(|w| w == b": ")?;
            if !says_serial(item.get(..colon)?) {
                return None;
            }
            (indent.checked_add(colon)?.checked_add(4)?, line.len())
        }
        None => table_value(line, indent)?,
    };
    while end > start && byte(line, end.saturating_sub(1)).is_some_and(|c| c.is_ascii_whitespace())
    {
        end = end.saturating_sub(1);
    }
    while start < end && byte(line, start) == Some(b' ') {
        start = start.saturating_add(1);
    }
    let value = line.get(start..end)?;
    (!value.is_empty() && value != SERIAL.placeholder.as_bytes()).then_some((start, end))
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
pub mod tests {
    use super::*;

    /// A redacted header (the layout of hwreport.md HR-1, 12 lines), then `body` from line 13.
    pub fn report(body: &str) -> String {
        format!(
            "{TITLE}\n\
             \n\
             Summary: Supported: 8 components. 19 sources listed, 1 not ok: nvml.\n\
             \n\
             As of: 2026-10-31 (status read 2026-10-31T12:00:00Z; inventory taken 2026-10-31T11:59:00Z)\n\
             \n\
             - Generated: 2026-10-31T12:00:00Z\n\
             - Perfy version: 0.1.448; service protocol 7, running for 2 h 05 min\n\
             - Windows: 10.0.26200\n\
             {FORMAT_LINE}\n\
             - Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC \
             addresses, interface aliases)\n\
             \n\
             {body}\n"
        )
    }

    /// The body line of a scrubbed one-line body, and the replacements.
    fn scrubbed_line(body: &str) -> (String, Replaced) {
        let (out, replaced) = scrub_report(&report(body)).unwrap();
        (out.split('\n').nth(12).unwrap().to_owned(), replaced)
    }

    /// Each class in its plain and Markdown-escaped forms: (line, scrubbed line, class).
    const CLASS_CASES: &[(&str, &str, &str)] = &[
        (
            "- net.0.entity: {12345678-9abc-def0-1234-56789abcdef0}",
            r"- net.0.entity: \<uuid\>",
            "uuid",
        ),
        (
            r"Volume\{12345678-9ABC-DEF0-1234-56789ABCDEF0\} mounted",
            r"Volume\<uuid\> mounted",
            "uuid",
        ),
        (
            "machine 12345678-9abc-def0-1234-56789abcdef0.",
            r"machine \<uuid\>.",
            "uuid",
        ),
        ("adapter 00:1A:2B:3C:4D:5E up", r"adapter \<mac\> up", "mac"),
        ("mac=00-1a-2b-3c-4d-5e", r"mac=\<mac\>", "mac"),
        ("EUI-64 00:1a:2b:ff:fe:3c:4d:5e", r"EUI-64 \<mac\>", "mac"),
        (
            "owner S-1-5-21-1111111111-2222222222-3333333333-1001.",
            r"owner \<sid\>.",
            "sid",
        ),
        (
            "owner S-1-12-1-1111111111-2222222222-3333333333-4444444444",
            r"owner \<sid\>",
            "sid",
        ),
        ("by jdoe@example.org today", r"by \<email\> today", "email"),
        ("by jdoe[@]example.org", r"by \<email\>", "email"),
        (r"by jdoe\[@\]example.org.", r"by \<email\>.", "email"),
        (
            r"| jean\_luc.doe\[@\]www\[.\]example.org |",
            r"| \<email\> |",
            "email",
        ),
        (
            r"cannot load C:\Users\Jdoe\bin\x.dll",
            r"cannot load %USERPROFILE%\bin\x.dll",
            "profile",
        ),
        (
            r"cannot load C:\\Users\\Jdoe\\AppData\\Local\\x.dll",
            r"cannot load %USERPROFILE%\\AppData\\Local\\x.dll",
            "profile",
        ),
        ("in c:/users/jdoe/src", "in %USERPROFILE%/src", "profile"),
        (
            r"in D:\\Users\\Marie Curie\\Documents",
            r"in %USERPROFILE%\\Documents",
            "profile",
        ),
        (
            r"in C:\\Users\\jean\_luc\\x",
            r"in %USERPROFILE%\\x",
            "profile",
        ),
        (
            r"path 'C:\Users\Marie Curie' read",
            "path '%USERPROFILE%' read",
            "profile",
        ),
        (
            "in C:\\\\Users\\\\J\u{e9}r\u{f4}me\\\\x",
            r"in %USERPROFILE%\\x",
            "profile",
        ),
        (
            "host DESKTOP-K3J5L8M joined",
            r"host \<computer-name\> joined",
            "computer",
        ),
        (
            "host LAPTOP-AB12CD34.",
            r"host \<computer-name\>.",
            "computer",
        ),
        (
            r"share \\\\DESKTOP-K3J5L8M\\data",
            r"share \\\\\<computer-name\>\\data",
            "computer",
        ),
        (
            "host desktop-k3j5l8m.lan",
            r"host \<computer-name\>.lan",
            "computer",
        ),
        (
            "key disk/Samsung%20SSD%20990%20PRO%202TB/S6Z1NJ0W123456X read",
            r"key disk/Samsung%20SSD%20990%20PRO%202TB/\<serial\> read",
            "serial",
        ),
        (
            r"key disk/WD\_BLACK%20SN850X/23456\_A1B2C3",
            r"key disk/WD\_BLACK%20SN850X/\<serial\>",
            "serial",
        ),
        (
            "- disk.0.serial: S6Z1NJ0W123456X",
            r"- disk.0.serial: \<serial\>",
            "serial",
        ),
        (
            r"- board.asset\_tag: AT-0001 ",
            r"- board.asset\_tag: \<serial\> ",
            "serial",
        ),
        (
            "- Serial number: 1234-5678",
            r"- Serial number: \<serial\>",
            "serial",
        ),
        // N4-TLS-04: a two-cell table row, a nested item, S/N and a service tag.
        (
            "| Serial number | S6Z1NJ0W123456X |",
            r"| Serial number | \<serial\> |",
            "serial",
        ),
        (
            r"| disk.0.serial\_number | S6Z1NJ0W123456X | ",
            r"| disk.0.serial\_number | \<serial\> | ",
            "serial",
        ),
        (
            "  - Serial number: S6Z1NJ0W123456X",
            r"  - Serial number: \<serial\>",
            "serial",
        ),
        ("- S/N: S6Z1NJ0W123456X", r"- S/N: \<serial\>", "serial"),
        (
            "- Service tag: 7XYZ123",
            r"- Service tag: \<serial\>",
            "serial",
        ),
        // N4-TLS-07: `_` and non-ASCII characters next to a SID, a computer name or a disk key; a non-ASCII local
        // part.
        (
            r"key HKU\S-1-5-21-1111111111-2222222222-3333333333-1001_Classes",
            r"key HKU\\<sid\>_Classes",
            "sid",
        ),
        (
            "owner \u{ab}S-1-5-21-1111111111-2222222222-3333333333-1001\u{bb}",
            "owner \u{ab}\\<sid\\>\u{bb}",
            "sid",
        ),
        (
            "copy DESKTOP-K3J5L8M_backup",
            r"copy \<computer-name\>_backup",
            "computer",
        ),
        (
            "host \u{ab}DESKTOP-K3J5L8M\u{bb}",
            "host \u{ab}\\<computer-name\\>\u{bb}",
            "computer",
        ),
        (
            "key entity_disk/Samsung%20SSD/S6Z1NJ0W123456X",
            r"key entity_disk/Samsung%20SSD/\<serial\>",
            "serial",
        ),
        (
            "by j\u{e9}r\u{f4}me.dupont\\[@\\]example.org",
            r"by \<email\>",
            "email",
        ),
        (
            "mail \u{c9}ric.martin@example.org today",
            r"mail \<email\> today",
            "email",
        ),
    ];

    #[test]
    fn each_class_is_replaced_in_its_plain_and_escaped_forms() {
        for (line, want, class) in CLASS_CASES {
            let (got, replaced) = scrubbed_line(line);
            assert_eq!(got, *want, "{line}");
            assert_eq!(replaced, [(13, *class)], "{line}");
        }
    }

    /// N4-TLS-02, -03 and -05: profile folders under the roots that perfy's redactor knows (NT device, UNC share,
    /// the long UNC and MUP forms), plain and escaped, also in a table cell; an escaped `\_` in a `/` path; an
    /// apostrophe in the name; a host or share name that holds or ends with apostrophes (N4-W2P-04); a spaced name
    /// that the line, a cell or a fourth space ends.
    const PROFILE_CASES: &[(&str, &str)] = &[
        (
            r"| lhm | degraded: \Device\HarddiskVolume3\Users\Jdoe\AppData\x.dll refused |",
            r"| lhm | degraded: %USERPROFILE%\AppData\x.dll refused |",
        ),
        (
            r"| lhm | degraded: \\Device\\HarddiskVolume3\\Users\\Jdoe\\AppData\\x.dll refused |",
            r"| lhm | degraded: %USERPROFILE%\\AppData\\x.dll refused |",
        ),
        (
            r"| lhm | \\FILESRV\C$\Users\Jdoe\AppData\x.dll |",
            r"| lhm | %USERPROFILE%\AppData\x.dll |",
        ),
        (
            r"| lhm | \\\\FILESRV\\C\$\\Users\\Jdoe\\AppData\\x.dll |",
            r"| lhm | %USERPROFILE%\\AppData\\x.dll |",
        ),
        (
            r"in \\?\UNC\FILESRV\share\Users\Jdoe\x",
            r"in %USERPROFILE%\x",
        ),
        (
            r"in \??\UNC\FILESRV\share\Users\Jdoe\x",
            r"in %USERPROFILE%\x",
        ),
        (
            r"in \\\\?\\UNC\\FILESRV\\share\\Users\\Jdoe\\x",
            r"in %USERPROFILE%\\x",
        ),
        (
            r"in \Device\Mup\;Z:0000000000012345\FILESRV\share\Users\Jdoe\x",
            r"in %USERPROFILE%\x",
        ),
        (
            r"in \\Device\\Mup\\FILESRV\\share\\Users\\Jdoe\\x",
            r"in %USERPROFILE%\\x",
        ),
        (
            r"in \\?\GLOBALROOT\Device\HarddiskVolume3\Users\Jdoe\x",
            r"in \\?\GLOBALROOT%USERPROFILE%\x",
        ),
        ("in //FILESRV/share/Users/Jdoe/x", "in %USERPROFILE%/x"),
        (
            r"cannot load c:/users/jean\_luc/src/x.dll",
            "cannot load %USERPROFILE%/src/x.dll",
        ),
        (
            r"load C:\Users\O'Brien\AppData\x.dll",
            r"load %USERPROFILE%\AppData\x.dll",
        ),
        (
            r"load C:\\Users\\O'Brien\\AppData\\x.dll",
            r"load %USERPROFILE%\\AppData\\x.dll",
        ),
        (r"path 'C:\Users\O'Brien' read", "path '%USERPROFILE%' read"),
        // N4-W2P-04: a host or share name that holds or ends with apostrophes.
        (r"in \\FILESRV\share'\Users\Jdoe\x", r"in %USERPROFILE%\x"),
        (r"in \\FILESRV\it''s\Users\Jdoe\x", r"in %USERPROFILE%\x"),
        (r"in \\FILESRV'\C$\Users\Jdoe\x", r"in %USERPROFILE%\x"),
        (
            r"in \\\\FILESRV\\share'\\Users\\Jdoe\\x",
            r"in %USERPROFILE%\\x",
        ),
        (
            r"in \\?\UNC\FILESRV\share'\Users\Jdoe\x",
            r"in %USERPROFILE%\x",
        ),
        (
            r"in \Device\Mup\FILESRV\share'\Users\Jdoe\x",
            r"in %USERPROFILE%\x",
        ),
        (r"profile C:\Users\Marie Curie", "profile %USERPROFILE%"),
        (r"profile C:\\Users\\Marie Curie", "profile %USERPROFILE%"),
        (
            r"| lhm | C:\\Users\\Marie Curie | 4 |",
            r"| lhm | %USERPROFILE% | 4 |",
        ),
        (
            r"C:\\Users\\Marie Curie could not be read",
            "%USERPROFILE% be read",
        ),
        // A shared folder's name is kept by its first words only when no separator follows the name.
        (r"in C:\Users\Public Jdoe\x", r"in %USERPROFILE%\x"),
        (r"in C:\\Users\\Default Jdoe\\x", r"in %USERPROFILE%\\x"),
    ];

    #[test]
    fn profile_folders_under_every_root_and_with_any_name_are_replaced() {
        for (line, want) in PROFILE_CASES {
            let (got, replaced) = scrubbed_line(line);
            assert_eq!(got, *want, "{line}");
            assert_eq!(replaced, [(13, "profile")], "{line}");
        }
    }

    /// N4-TLS-02: a volume root holds a GUID, which goes with the folder into one placeholder.
    #[test]
    fn a_profile_folder_under_a_volume_root_is_replaced_with_its_guid() {
        for (line, want) in [
            (
                r"load \\?\Volume{12345678-9abc-def0-1234-56789abcdef0}\Users\Jdoe\x.dll",
                r"load %USERPROFILE%\x.dll",
            ),
            (
                r"load \??\Volume{12345678-9abc-def0-1234-56789abcdef0}\Users\Jdoe\x.dll",
                r"load %USERPROFILE%\x.dll",
            ),
            (
                r"load \\\\?\\Volume\{12345678-9abc-def0-1234-56789abcdef0\}\\Users\\Jdoe\\x.dll",
                r"load %USERPROFILE%\\x.dll",
            ),
        ] {
            let (got, replaced) = scrubbed_line(line);
            assert_eq!(got, want, "{line}");
            assert_eq!(replaced, [(13, "profile"), (13, "uuid")], "{line}");
        }
    }

    /// A run of pairs is taken whole: after `MAC:` it starts at the `AC` of the label, which goes with it.
    #[test]
    fn a_run_of_pairs_glued_to_a_label_is_replaced_whole() {
        assert_eq!(scrubbed_line("MAC:00:1A:2B:3C:4D:5E").0, r"M\<mac\>");
    }

    /// Matches of two rules that overlap are replaced together, under the first rule's placeholder: a computer name
    /// glued to a path takes the path's drive letter, and neither is cut.
    #[test]
    fn overlapping_matches_are_replaced_as_one() {
        let (got, replaced) = scrubbed_line(r"DESKTOP-K3J5L8MC:\Users\Jdoe\x");
        assert_eq!(got, r"%USERPROFILE%\x");
        assert_eq!(replaced, [(13, "computer"), (13, "profile")]);
    }

    /// Found by the property test: a folder name with a space ran to the `/` of a disk key after it, and the key
    /// lost its `disk/`, so its serial number stayed. Each rule now scans the whole line, and `C:\Users\ ` names no
    /// folder.
    #[test]
    fn a_rule_does_not_hide_another_rules_match() {
        let (got, replaced) = scrubbed_line(r"C:\Users\Jdoe disk/Samsung%20SSD/S6Z1NJ0W123456X");
        assert_eq!(got, r"%USERPROFILE%/Samsung%20SSD/\<serial\>");
        assert_eq!(replaced, [(13, "profile"), (13, "serial")]);
        let (got, _) = scrubbed_line(r"C:\Users\ disk/Samsung%20SSD/S6Z1NJ0W123456X");
        assert_eq!(got, r"C:\Users\ disk/Samsung%20SSD/\<serial\>");
    }

    /// Text that looks close to an identifier and is not one.
    const NEAR_MISSES: &[&str] = &[
        "system S-1-5-18 and administrators S-1-5-32-544",
        "S-1-5 and S-1-5-21",
        "GPU 1002:7550 at 3840x2160 60.00 Hz",
        "driver 32.0.21030.2001",
        "read 2026-10-31T21:05:00Z, at 21:05:00",
        r"under %USERPROFILE%\\AppData\\Local",
        r"\<uuid\> \<mac\> \<sid\> \<email\> \<computer-name\> \<user-name\> \<serial\> \<interface-alias\>",
        "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        r"C:\\Users\\Public\\Documents and C:\Users\Default\x and C:\Users\All Users\y",
        r"C:\\Users\\\<user\>\\x and C:\Users\<user-name>\x and C:\Users\%USERNAME%\x",
        "laptop-specific settings, Desktop-Edition, DESKTOP-ABC123, LAPTOP-SPECIFICS",
        "00:11:22:33:44 and 00:11:22:33:44:55:66:77:88:99 and 00:11-22:33:44:55",
        "12345678-9abc-def0-1234-56789abcdef and 12345678-9abc-def0-1234-56789abcdef01",
        "- cpu.serialization: none",
        "x@localhost and a@b and @example.org and jdoe@example.c",
        r"disk/ and disk/model and the disk/\<serial\>",
        "C:\\Users\\ and C:\\Users and C: Users",
        r"\\.\pipe\Users\x and \\?\GLOBALROOT and \Device\HarddiskVolume3\Windows and \\FILESRV\C$\Users\Public\x",
        r"settings in C:\Users\Public are shared, as C:\Users\Default User\NTUSER.DAT is",
        "- board.serial_ports: 2",
        "  - disk.serial count: 2",
        "| Serial port | COM1 |",
        "| disk 0 | Serial number | 2 TB |",
        "- Answer s/no: x, SN850X",
        "PS-1-5-21-1111111111-2222222222-3333333333-1001, XDESKTOP-K3J5L8M, DESKTOP-K3J5L8MX9, mydisk/a/b",
    ];

    /// The shapes that conventions.md §4 says no rule finds (N4-TLS-07, N4-TLS-08): a computer name in mixed case
    /// or in lower case without a digit, a UUID cut by the writer's ellipsis, a MAC address without separators, an
    /// e-mail address with a non-ASCII domain, a serial number in a table of more than two columns. A rule that
    /// starts to find one changes that list.
    const DOCUMENTED_LIMITS: &[&str] = &[
        "host Desktop-K3J5L8M and desktop-abcdefg.lan",
        "id 12345678-9abc-def0-1234-56789ab\u{2026}",
        "adapter 001A2B3C4D5E",
        "by jdoe\\[@\\]ex\u{e4}mple.de",
        "| disk 0 | S6Z1NJ0W123456X | 2 TB |",
    ];

    #[test]
    fn the_documented_limits_hold() {
        for line in DOCUMENTED_LIMITS {
            let text = report(line);
            assert_eq!(scrub_report(&text).unwrap(), (text, Vec::new()), "{line}");
        }
    }

    #[test]
    fn near_misses_are_kept() {
        for line in NEAR_MISSES {
            let text = report(line);
            let (out, replaced) = scrub_report(&text).unwrap();
            assert_eq!(out, text, "{line}");
            assert!(replaced.is_empty(), "{line}: {replaced:?}");
            assert!(check_report(&text).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_report_written_with_no_redact_or_another_text_is_refused() {
        let good = report("## Hardware support");
        let on = "- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, \
                  MAC addresses, interface aliases)";
        assert!(good.contains(on));
        let cases = [
            (
                good.replace(
                    on,
                    "- Redaction: off (--no-redact): the report may contain identifiers",
                ),
                "--no-redact",
            ),
            (
                good.replace(TITLE, "# Perfy report"),
                "not a Perfy hardware report",
            ),
            (format!("\n{good}"), "not a Perfy hardware report"),
            (
                "jdoe@example.org\n".to_owned(),
                "not a Perfy hardware report",
            ),
            (String::new(), "not a Perfy hardware report"),
            (
                good.replace(FORMAT_LINE, "- Generated again"),
                "format line is missing",
            ),
            (
                good.replace(FORMAT_LINE, "- Report: hardware, format 3"),
                "unknown report format",
            ),
            (
                good.replace(FORMAT_LINE, "- Report: hardware, format 0"),
                "unknown report format",
            ),
            (
                good.replace(FORMAT_LINE, &format!("{FORMAT_LINE}\n{FORMAT_LINE}")),
                "more than one format line",
            ),
            (
                good.replace(on, "- Something else"),
                "redaction line is missing",
            ),
            (
                good.replace(on, "- Redaction: partial"),
                "unknown redaction line",
            ),
            // The header ends at the first section: a format line below it is data.
            (
                good.replace(FORMAT_LINE, "- Windows again").replace(
                    "## Hardware support",
                    &format!("## Hardware support\n{FORMAT_LINE}"),
                ),
                "format line is missing",
            ),
        ];
        for (text, why) in cases {
            let err = scrub_report(&text).unwrap_err();
            assert!(err.contains(why), "{why}: {err}");
            let problems = check_report(&text);
            assert!(
                problems.iter().any(|p| p.contains(why)),
                "{why}: {problems:?}"
            );
        }
        assert_eq!(scrub_report(&good).unwrap().0, good);
    }

    /// N4-TLS-01: text that the report's writer cannot have written is refused by the scrub and by the check, below
    /// the header too. Notes appended in UTF-16LE (as Windows PowerShell 5.1 `>>` appends them) hold U+0000 after
    /// each ASCII character, the writer escapes every control and invisible character, and a second report may have
    /// been written with `--no-redact`.
    #[test]
    fn a_part_that_the_writer_did_not_write_is_refused() {
        let good = report("## Hardware support\n- CPU: Supported (AMD Ryzen 9 9950X3D)");
        let notes = "contact jdoe@example.org on DESKTOP-K3J5L8M, C:\\Users\\Jdoe\r\n";
        let utf16: String = notes.chars().flat_map(|c| [c, '\0']).collect();
        let second = |redaction: &str| {
            format!(
                "{TITLE}\n\n{FORMAT_LINE}\n{redaction}\n\n## Inventory\n- net.0.alias: Marie Curie home\n"
            )
        };
        let no_redact =
            second("- Redaction: off (--no-redact): the report may contain identifiers");
        let cases = [
            (format!("{good}{utf16}"), "line 15: a raw U+0000 character"),
            (format!("{good}{no_redact}"), "line 15: a second report"),
            (
                format!("{good}{}", second("- Redaction: on (user name)")),
                "a second report",
            ),
            (format!("{good}\u{feff}{no_redact}"), "U+FEFF"),
            (
                format!("{good}- note: \u{1b}[8mhidden\u{1b}[0m\n"),
                "U+001B",
            ),
            (format!("{good}- note: \u{202e}gro.elpmaxe\n"), "U+202E"),
            (format!("{good}- note: a\u{200b}b\n"), "U+200B"),
            (format!("{good}- note:\tx\n"), "U+0009"),
            (format!("{good}- note: covered\rshown\n"), "U+000D"),
            (format!("{good}- note: \u{85}\n"), "U+0085"),
            (
                good.replacen("\n\nSummary", &format!("\n{TITLE}\n\nSummary"), 1),
                "line 2: a second report",
            ),
            (
                format!("{good}- Report: hardware, format 1\n"),
                "a second report",
            ),
        ];
        for (text, why) in cases {
            let err = scrub_report(&text).unwrap_err();
            assert!(err.contains(why), "{why}: {err}");
            let problems = check_report(&text);
            assert!(
                problems.first().is_some_and(|p| p.contains(why)),
                "{why}: {problems:?}"
            );
            for p in std::iter::once(&err).chain(&problems) {
                assert!(!p.contains("jdoe") && !p.contains("Curie"), "{p}");
            }
        }
        // Line ends, CR LF included, and a byte order mark at the start are not foreign text.
        let crlf = format!("\u{feff}{}", good.replace('\n', "\r\n"));
        assert_eq!(scrub_report(&crlf).unwrap().0, crlf);
        assert!(check_report(&crlf).is_empty(), "{:?}", check_report(&crlf));
    }

    /// The raw characters that [`refusal`] refuses are the ones the report's writer escapes: the code points of
    /// `perfy_model::sanitize::needs_escape`, which xtask cannot call (it has no dependency), are those of
    /// [`escaped_by_writer`].
    #[test]
    fn the_refused_raw_characters_are_the_ones_the_writer_escapes() {
        fn code_points(source: &str, signature: &str) -> Vec<String> {
            let body = source.split(signature).nth(1).unwrap();
            let body = &body[..body.find("\n}\n").unwrap()];
            body.split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|w| w.starts_with("0x"))
                .map(str::to_owned)
                .collect()
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let writer =
            std::fs::read_to_string(root.join("crates/perfy-model/src/sanitize.rs")).unwrap();
        let check = std::fs::read_to_string(root.join("xtask/src/reportscrub.rs")).unwrap();
        let want = code_points(&writer, "pub fn needs_escape(c: char) -> bool {");
        assert!(want.len() > 30, "{want:?}");
        assert_eq!(
            code_points(&check, "fn escaped_by_writer(c: char) -> bool {"),
            want
        );
    }

    /// The hardware report that `perfy report --hardware` writes in its golden test (HR-1; redacted, from the
    /// test's fixture machine).
    fn writers_golden_report() -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        std::fs::read_to_string(root.join("crates/perfy/tests/golden/hwreport-documents.md"))
            .unwrap()
    }

    /// HR-4 contract with the writer (HR-1): a report as perfy writes it has this module's title and format line,
    /// passes every refusal (raw characters, a second report, the header) and holds no identifier.
    #[test]
    fn the_writers_golden_report_passes_the_check() {
        assert_eq!(check_report(&writers_golden_report()), Vec::<String>::new());
    }

    /// HR-4 contract with the writer (HR-1): the scrub leaves a report as perfy writes it unchanged.
    #[test]
    fn the_scrub_leaves_the_writers_golden_report_unchanged() {
        let golden = writers_golden_report();
        assert_eq!(scrub_report(&golden), Ok((golden.clone(), Replaced::new())));
    }

    /// The report of the writer's content test (format 2: readings, versions, the broker's chip IDs, the inventory
    /// families of DEC-248, and the facts that the writer leaves out).
    fn writers_content_report() -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        std::fs::read_to_string(root.join("crates/perfy/tests/golden/hwreport-content.md")).unwrap()
    }

    /// HRS-9: a report of format 2 as perfy writes it (Readings, versions, chip IDs line, USB devices, platform
    /// devices, adapter descriptions, battery and Windows facts) passes the check, is left unchanged by the scrub,
    /// and says format 2.
    #[test]
    fn a_format_2_report_with_readings_passes_the_check_and_is_left_unchanged() {
        let content = writers_content_report();
        assert!(
            content.contains(&format!("\n{FORMAT_LINE}\n")),
            "{FORMAT_LINE}"
        );
        assert!(content.contains("## Readings"));
        assert_eq!(check_report(&content), Vec::<String>::new());
        assert_eq!(
            scrub_report(&content),
            Ok((content.clone(), Replaced::new()))
        );
    }

    /// A tester's report of an older Perfy (format 1) is still read; any other format is refused.
    #[test]
    fn formats_1_and_2_are_read_and_others_are_refused() {
        let body = "## Inventory\n- cpu.name: AMD Ryzen 9 9950X3D";
        for line in [FORMAT_LINE, FORMAT_LINE_1] {
            let text = report(body).replace(FORMAT_LINE, line);
            assert_eq!(check_report(&text), Vec::<String>::new(), "{line}");
            assert_eq!(scrub_report(&text).unwrap().0, text);
        }
        assert_eq!(FORMAT_LINE_1, "- Report: hardware, format 1");
        assert_eq!(FORMAT_LINE, "- Report: hardware, format 2");
    }

    /// HRS-9: the free text that format 2 adds is checked like the rest: a USB product name, an adapter's
    /// description, a platform device's name, a battery's name and a reason in the chip IDs line; and the keys that
    /// a hand-edited or newer report may add for an identifier (an instance ID, a unique ID, a product key, a serial
    /// number of a battery or a USB device) lose their values.
    #[test]
    fn the_free_text_of_format_2_is_scrubbed_like_the_rest() {
        let cases = [
            (
                r"- usb.0.name: NZXT Kraken jdoe\[@\]example.org",
                r"- usb.0.name: NZXT Kraken \<email\>",
                "email",
            ),
            (
                "- net.0.description: Realtek 00-1A-2B-3C-4D-5E",
                r"- net.0.description: Realtek \<mac\>",
                "mac",
            ),
            (
                r"- platform.0.name: Bridge \{12345678-9abc-def0-1234-56789abcdef0\}",
                r"- platform.0.name: Bridge \<uuid\>",
                "uuid",
            ),
            (
                r"- battery.0.name: Pack of C:\\Users\\Jdoe\\x",
                r"- battery.0.name: Pack of %USERPROFILE%\\x",
                "profile",
            ),
            (
                r"  - Super I/O chip IDs the broker read: not read \(on DESKTOP-K3J5L8M\)",
                r"  - Super I/O chip IDs the broker read: not read \(on \<computer-name\>\)",
                "computer",
            ),
            (
                "- battery.0.serial: 4EXAMPLESERIAL123",
                r"- battery.0.serial: \<serial\>",
                "serial",
            ),
            (
                r"- usb.0.instance\_id: USB\\VID\_1E71\&PID\_2007\\5\&2A3B4C5D\&0\&3",
                r"- usb.0.instance\_id: \<serial\>",
                "serial",
            ),
            (
                r"- battery.0.unique\_id: 0A1B2C3D",
                r"- battery.0.unique\_id: \<serial\>",
                "serial",
            ),
            (
                "- os.product\\_key: AAAAA-BBBBB-CCCCC-DDDDD-EEEEE",
                r"- os.product\_key: \<serial\>",
                "serial",
            ),
        ];
        for (line, scrubbed, class) in cases {
            let text = report(&format!("## Inventory\n{line}"));
            let problems = check_report(&text);
            assert!(
                problems.iter().any(|p| p.ends_with(class)),
                "{line}: {problems:?}"
            );
            let (out, replaced) = scrub_report(&text).unwrap();
            assert!(out.contains(scrubbed), "{line}: {out}");
            assert!(
                replaced.iter().any(|(_, c)| *c == class),
                "{line}: {replaced:?}"
            );
            assert_eq!(check_report(&out), Vec::<String>::new(), "{line}");
        }
    }

    /// Readings carry no identifier by their shape (a label, a metric name, a source, numbers with units), so the
    /// rows of the table are not touched, whatever the numbers look like; and a row that did hold an identifier
    /// would lose it.
    #[test]
    fn the_readings_table_is_not_mistaken_for_identifiers_and_is_checked() {
        let rows = "## Readings\n\
                    | Series | Metric | Source | Last | Min | Max | Samples |\n\
                    |---|---|---|---|---|---|---|\n\
                    | Board temp4 \\(CPU\\): Temperature | board.temp | pawnio | 35.0 °C | 34.5 °C | 61.0 °C | 600 |\n\
                    | Network adapter 1: Wi-Fi signal | net.wifi.rssi | wlan | \\-58 dBm | \\-71 dBm | \\-40 dBm | 3 |\n\
                    | CPU core 0 thread 1: Clock | cpu.freq.actual | pdh-cpu | 5450 MHz | 3000 MHz | 5700 MHz | 600 |\n\
                    | WD\\_BLACK SN850X 4000GB: Temperature | disk.temp | nvme | no sample | - | - | 0 |";
        let text = report(rows);
        assert_eq!(check_report(&text), Vec::<String>::new());
        assert_eq!(scrub_report(&text).unwrap().0, text);
        let hostile = text.replace(
            "Network adapter 1",
            "Network adapter 00:1A:2B:3C:4D:5E of jdoe\\[@\\]example.org",
        );
        let problems = check_report(&hostile);
        assert!(problems.iter().any(|p| p.ends_with("mac")), "{problems:?}");
        assert!(
            problems.iter().any(|p| p.ends_with("email")),
            "{problems:?}"
        );
        let out = scrub_report(&hostile).unwrap().0;
        assert!(!out.contains("jdoe") && !out.contains("1A:2B"), "{out}");
    }

    /// A report in the layout of format 1 with a tester's identifiers left in it.
    pub fn tester_report() -> String {
        report(
            "## Hardware support\n\
             Summary: Supported: 8 components.\n\
             - Network device: Supported (Intel Ethernet, 00-1A-2B-3C-4D-5E)\n\
             \n\
             ## Sources\n\
             | Source | Name | Status | Reads | Metrics |\n\
             |---|---|---|---|---|\n\
             | nvml | NVIDIA GPU library | unavailable: not present (code 3) | 0 | none |\n\
             | lhm | Board sensors | degraded: C:\\\\Users\\\\Jdoe\\\\AppData\\\\x.dll refused (code 9) | 4 | none |\n\
             \n\
             ## Inventory\n\
             - display.0.name: DELL U2723QE jdoe\\[@\\]example.org\n\
             - net.0.entity: net/\\{12345678-9abc-def0-1234-56789abcdef0\\}\n\
             - disk.0.serial: S6Z1NJ0W123456X\n\
             - system.owner: S-1-5-21-1111111111-2222222222-3333333333-1001 on DESKTOP-K3J5L8M",
        )
    }

    /// The fake identifiers of [`tester_report`].
    pub const TESTER_SECRETS: [&str; 7] = [
        "1A-2B-3C",
        "Jdoe",
        "jdoe",
        "12345678",
        "S6Z1NJ0W",
        "1111111111",
        "K3J5L8M",
    ];

    #[test]
    fn a_testers_report_is_scrubbed_line_by_line() {
        let (out, replaced) = scrub_report(&tester_report()).unwrap();
        assert_eq!(
            replaced,
            [
                (15, "mac"),
                (21, "profile"),
                (24, "email"),
                (25, "uuid"),
                (26, "serial"),
                (27, "sid"),
                (27, "computer"),
            ]
        );
        for secret in TESTER_SECRETS {
            assert!(!out.contains(secret), "{secret}");
        }
        assert_eq!(out.lines().count(), tester_report().lines().count());
        assert!(out.contains(r"degraded: %USERPROFILE%\\AppData\\x.dll refused (code 9)"));
    }

    #[test]
    fn scrubbing_twice_gives_the_same_text() {
        let (once, _) = scrub_report(&tester_report()).unwrap();
        let (twice, replaced) = scrub_report(&once).unwrap();
        assert_eq!(twice, once);
        assert!(replaced.is_empty(), "{replaced:?}");
        assert!(check_report(&once).is_empty(), "{:?}", check_report(&once));
    }

    #[test]
    fn check_messages_name_the_line_and_the_class_never_the_value() {
        let problems = check_report(&tester_report());
        assert_eq!(
            problems,
            [
                "line 15: mac",
                "line 21: profile",
                "line 24: email",
                "line 25: uuid",
                "line 26: serial",
                "line 27: sid",
                "line 27: computer",
            ]
        );
        let header = check_report("# Perfy report\njdoe@example.org\n");
        assert_eq!(header.len(), 2, "{header:?}");
        assert!(
            header
                .iter()
                .all(|p| !p.contains("jdoe") && !p.contains("example"))
        );
    }

    #[test]
    fn crlf_line_ends_a_byte_order_mark_and_the_last_line_end_are_kept() {
        let text = format!(
            "\u{feff}{}",
            report("owner DESKTOP-K3J5L8M").replace('\n', "\r\n")
        );
        let (out, replaced) = scrub_report(&text).unwrap();
        assert_eq!(out, text.replace("DESKTOP-K3J5L8M", COMPUTER.placeholder));
        assert_eq!(replaced, [(13, "computer")]);
    }

    /// A placeholder can let a neighbour match: the drive letter `C` after `5E` made a seventh, three-digit pair, so
    /// the address matched only once the path was a placeholder. The same scrub finds it, so the check passes on
    /// its result.
    #[test]
    fn a_match_that_a_placeholder_completes_is_found_in_the_same_scrub() {
        let (got, replaced) = scrubbed_line(r"00:1A:2B:3C:4D:5EC:\Users\Jdoe\x");
        assert_eq!(got, r"\<mac\>%USERPROFILE%\x");
        assert_eq!(replaced, [(13, "profile"), (13, "mac")]);
    }

    /// Deterministic xorshift64* (xtask has no dependency, so no perfy-testkit).
    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }

        fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[self.below(items.len())]
        }
    }

    /// Identifier forms the property test injects, and the part of each that must not survive.
    const SECRETS: &[(&str, &str)] = &[
        ("{12345678-9abc-def0-1234-56789abcdef0}", "56789abcdef0"),
        (r"\{12345678-9ABC-DEF0-1234-56789ABCDEF0\}", "56789ABCDEF0"),
        ("00:1A:2B:3C:4D:5E", "2B:3C:4D"),
        ("00-1a-2b-3c-4d-5e", "2b-3c-4d"),
        (
            "S-1-5-21-1111111111-2222222222-3333333333-1001",
            "2222222222",
        ),
        ("jdoe@example.org", "jdoe"),
        (r"jdoe\[@\]example.org", "jdoe"),
        (r"C:\\Users\\Jdoe\\AppData", "Jdoe"),
        (r"C:\Users\Marie Curie\Documents", "Curie"),
        (r"\\Device\\HarddiskVolume3\\Users\\Jdoe\\x", "Jdoe"),
        (r"\\FILESRV\C$\Users\Jdoe\x", "Jdoe"),
        (r"\\FILESRV\share'\Users\Jdoe\x", "Jdoe"),
        (r"C:\Users\O'Brien\x", "Brien"),
        (r"c:/users/jean\_luc/x", "luc"),
        ("DESKTOP-K3J5L8M", "K3J5L8M"),
        ("LAPTOP-AB12CD34", "AB12CD34"),
        ("disk/Samsung%20SSD/S6Z1NJ0W123456X", "S6Z1NJ0W"),
    ];

    /// Text around them: Markdown specials and escapes, controls and bidirectional characters written as escapes
    /// (raw ones are refused: [`random_reports_with_a_raw_control_are_refused`]), non-ASCII characters, near misses
    /// and openings of identifiers.
    const NOISE: &[&str] = &[
        r"\[link\]\(http\)",
        r"\*\_\`\<b\>\|\!\#\~\$\&",
        r"\\u\{1b\}\\u\{202e\}",
        r"\\u\{2066\}\\u\{7\}",
        "J\u{e9}r\u{f4}me \u{4e2d}\u{6587}",
        "S-1-5-18",
        "1002:7550",
        "2026-10-31T21:05:00Z",
        "%USERPROFILE%",
        r"\<uuid\>",
        "C:\\",
        "@",
        "[@]",
        "S-1-",
        "{",
        r"\\",
        "disk/",
        "- ",
        ": ",
        "laptop-specific",
    ];

    /// Separators between fragments, so that an injected identifier stays one.
    const JOINS: &[&str] = &[" ", ", ", " | ", ": ", " (", ") ", "; "];

    /// Runs repeated up to 200 times.
    const RUNS: &[&str] = &[
        "a",
        "@",
        "1",
        "-",
        r"\",
        "{",
        "S-1-",
        ":",
        "00:",
        r"C:\Users\",
        " ",
    ];

    fn random_line(rng: &mut Rng, secrets: &mut Vec<&'static str>) -> String {
        let mut line = String::new();
        if rng.below(4) == 0 {
            line.push_str(rng.pick(&[
                "- disk.0.serial: ",
                "  - S/N: ",
                "| Service tag | ",
                "- ",
                "| ",
                "",
            ]));
        }
        for n in 0..rng.below(8) {
            if n > 0 {
                line.push_str(rng.pick(JOINS));
            }
            match rng.below(4) {
                0 => {
                    let (form, secret) = SECRETS[rng.below(SECRETS.len())];
                    line.push_str(form);
                    secrets.push(secret);
                }
                1 => {
                    let run = rng.pick(RUNS);
                    line.push_str(&run.repeat(1 + rng.below(200)));
                }
                _ => line.push_str(rng.pick(NOISE)),
            }
        }
        line
    }

    fn property(seed: u64, cases: usize) {
        let mut rng = Rng(seed);
        let header = report("");
        let header = header.trim_end_matches('\n');
        for case in 0..cases {
            let mut secrets = Vec::new();
            let lines: Vec<String> = (0..1 + rng.below(12))
                .map(|_| random_line(&mut rng, &mut secrets))
                .collect();
            let text = report(&lines.join("\n"));
            let (out, _) = scrub_report(&text).unwrap_or_else(|e| panic!("case {case}: {e}"));
            let left = check_report(&out);
            assert!(left.is_empty(), "case {case}: {left:?}\n{text}");
            assert_eq!(scrub_report(&out).unwrap().0, out, "case {case}");
            assert_eq!(
                out.matches('\n').count(),
                text.matches('\n').count(),
                "case {case}"
            );
            assert!(out.starts_with(header), "case {case}");
            for secret in secrets {
                assert!(!out.contains(secret), "case {case}: {secret}\n{text}");
            }
        }
    }

    /// Random reports: no panic, the scrubbed text passes the check and is a fixed point, the line count and the
    /// header stay, and no injected identifier survives.
    #[test]
    fn random_reports_are_scrubbed_to_a_text_that_the_check_passes() {
        property(0x5EED_0001_2026_1101, 1500);
    }

    /// Characters that the writer escapes, and so never writes raw: C0 and C1 controls, DEL, bidirectional and
    /// zero-width characters, a byte order mark that is not the first character, a tag character, a noncharacter.
    const RAW: &[char] = &[
        '\0',
        '\u{7}',
        '\t',
        '\r',
        '\u{1b}',
        '\u{7f}',
        '\u{85}',
        '\u{9f}',
        '\u{ad}',
        '\u{61c}',
        '\u{200b}',
        '\u{200e}',
        '\u{2028}',
        '\u{202e}',
        '\u{2066}',
        '\u{2069}',
        '\u{feff}',
        '\u{e0041}',
        '\u{fffe}',
    ];

    /// N4-TLS-01: a random report with one raw character that the writer escapes, at any place after the title, is
    /// refused by the scrub and by the check, without a panic, and no message holds a value.
    #[test]
    fn random_reports_with_a_raw_control_are_refused() {
        let mut rng = Rng(0x5EED_0004_2026_1101);
        for case in 0..1500 {
            let mut secrets = Vec::new();
            let lines: Vec<String> = (0..1 + rng.below(12))
                .map(|_| random_line(&mut rng, &mut secrets))
                .collect();
            let text = report(&lines.join("\n"));
            let boundaries: Vec<usize> = (TITLE.len() + 1..=text.len())
                .filter(|&i| text.is_char_boundary(i))
                .collect();
            let at = boundaries[rng.below(boundaries.len())];
            let raw = RAW[rng.below(RAW.len())];
            // CR before LF is a line end, not a raw character.
            if raw == '\r' && text[at..].starts_with('\n') {
                continue;
            }
            let text = format!("{}{raw}{}", &text[..at], &text[at..]);
            let err = scrub_report(&text).expect_err(&format!("case {case}: {text:?}"));
            assert!(
                err.contains(&format!("U+{:04X}", u32::from(raw))),
                "case {case}: {err}"
            );
            assert_eq!(check_report(&text).first(), Some(&err), "case {case}");
            for secret in secrets {
                assert!(!err.contains(secret), "case {case}: {err}");
            }
        }
    }

    /// Arbitrary text (any bytes, read as UTF-8 with replacement), 10^6 cases (slow tier, conventions.md §2.4):
    /// no panic, and the scrubbed text passes the check and is a fixed point.
    #[test]
    fn slow_arbitrary_text_campaign() {
        const ALPHABET: &[u8] =
            b"0123456789abcdefABCDEFSsUuXx@[].:-_\\/{}%' \r\x1b\xc3\xa9\xe2\x80\xae";
        let mut rng = Rng(0x5EED_0003_2026_1101);
        for case in 0..1_000_000 {
            let len = rng.below(96);
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    if rng.below(8) == 0 {
                        (rng.next_u64() & 0xFF) as u8
                    } else {
                        ALPHABET[rng.below(ALPHABET.len())]
                    }
                })
                .collect();
            let text = String::from_utf8_lossy(&bytes);
            let _ = refusal(&text);
            let (out, _) = scrub_text(&text);
            let left = identifier_problems(&out);
            assert!(left.is_empty(), "case {case}: {left:?} {bytes:?}");
            assert_eq!(scrub_text(&out).0, out, "case {case}: {bytes:?}");
        }
    }

    /// A hostile line costs linear time: 1 MiB of near-matches is scrubbed well within the test's time limit.
    #[test]
    fn a_long_hostile_line_is_scanned_in_linear_time() {
        let local = format!("{}@{}", "a".repeat(64), "b".repeat(250));
        let runs = [
            "a",
            "a@",
            local.as_str(),
            r"C:\Users\",
            r"C:\\Users\\x y z w ",
            "S-1-1",
            "S-1-1-",
            "00:",
            "{0",
            "disk/a",
            r"jdoe\_",
            r"\\Device\\",
            r"\\\\h\\s\\",
            r"\\?\Volume{0",
            r"\\?\UNC\h\",
            r"\Device\Mup\;",
            r"c:/users/a\_",
            "O'",
        ];
        for run in runs {
            let line = run.repeat((1 << 20) / run.len());
            let start = std::time::Instant::now();
            let (out, _) = scrub_report(&report(&line)).unwrap();
            assert!(check_report(&out).is_empty(), "{run}");
            assert!(
                start.elapsed().as_secs() < 30,
                "{run}: {:?}",
                start.elapsed()
            );
        }
    }
}
