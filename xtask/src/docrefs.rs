//! What the documents point to exists (item 715, BC-3987): the quick step "documents" of the gate reads every tracked
//! Markdown file and refuses a relative link to a file or folder that is not in the repository, a link to a heading
//! that its document does not have, a section number that no heading of the named document carries (`file.md §x.y`),
//! a decision (`DEC-n`) without a row in the decision log, a bug class (`BC-n`) that the bug-class file does not
//! name, a `cargo xtask` command that does not exist, and a repository path in code marks that does not exist.
//!
//! The last two rules leave out the dated records ([`is_record`]): a review states what it saw, and a file or a
//! command it names may be gone since. [`ABSENT_PATHS`] lists the paths that a present document names although they
//! do not exist, each with its reason; an entry that no document names any more, or whose path exists, is refused too.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// The decision log: each decision has a table row `| DEC-n | ...`.
const DECISIONS: &str = "docs/decisions.md";
/// The bug classes: every class has a heading, and a number that was given up is named in a class.
const BUG_CLASSES: &str = "docs/dev/bug-classes.md";
/// The file whose `match` names every command of `cargo xtask`.
const COMMANDS: &str = "xtask/src/main.rs";

/// The dated records: they keep the words of their day.
const RECORDS: [&str; 6] = [
    "CHANGELOG.md",
    "docs/dev/PROGRESS.md",
    "docs/dev/reviews/",
    "docs/dev/runs/",
    "docs/design/review-notes/",
    "docs/security/audits/",
];

/// The top folders whose paths are checked when a document names them in code marks.
const TOP_FOLDERS: [&str; 10] = [
    ".cargo",
    ".config",
    "assets",
    "crates",
    "docs",
    "installer",
    "scripts",
    "supply-chain",
    "tests",
    "xtask",
];

/// Paths that a present document names although the repository does not hold them, with the reason.
const ABSENT_PATHS: [(&str, &str); 5] = [
    (
        "crates/perfy/tests/ui_pages.rs",
        "the review of 2026-10-06 names the test file of its day",
    ),
    (
        "docs/dev/acceptance.md",
        "the report of the acceptance run, not written yet",
    ),
    (
        "docs/hardware/cross-check.md",
        "the report of the cross-check, not written yet",
    ),
    (
        "installer/wix-7.0.0.sha256",
        "the manifest of an earlier WiX version, in the history",
    ),
    ("xtask/src/vcredist.rs", "DEC-186 records its removal"),
];

/// Whether `path` is a dated record, which keeps the words of its day.
fn is_record(path: &str) -> bool {
    RECORDS
        .iter()
        .any(|r| path == *r || r.ends_with('/') && path.starts_with(r))
}

/// The step "documents" of the gate: the problems of the repository's documents, the working tree's changes included.
pub fn problems(repo: &Path) -> Vec<String> {
    match crate::index::files_with_worktree(repo) {
        Ok(files) => {
            let files: Vec<(&str, &[u8])> = files
                .iter()
                .map(|f| (f.path.as_str(), f.content.as_slice()))
                .collect();
            problems_in(&files, &ABSENT_PATHS)
        }
        Err(e) => vec![e],
    }
}

/// The problems of the documents among `files` (every file of the repository with its content).
fn problems_in(files: &[(&str, &[u8])], absent: &[(&str, &str)]) -> Vec<String> {
    let text_of = |path: &str| {
        files
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, c)| String::from_utf8_lossy(c).into_owned())
    };
    let mut problems = Vec::new();
    let mut read = |path: &str| {
        text_of(path).unwrap_or_else(|| {
            problems.push(format!(
                "{path} is missing: the documents are checked with it"
            ));
            String::new()
        })
    };
    let decisions: BTreeSet<String> = read(DECISIONS)
        .lines()
        .filter_map(|l| l.strip_prefix("| DEC-"))
        .map(|l| digits(l).to_owned())
        .collect();
    let classes: BTreeSet<String> = ids(&read(BUG_CLASSES), "BC-").map(str::to_owned).collect();
    let commands: BTreeSet<String> = commands(&read(COMMANDS));

    let mut paths: BTreeSet<&str> = files.iter().map(|(p, _)| *p).collect();
    for (p, _) in files {
        let mut folder = *p;
        while let Some((parent, _)) = folder.rsplit_once('/') {
            paths.insert(parent);
            folder = parent;
        }
    }
    // A document names a crate's file from the crate's folder too (`tests/ui_shell.rs`).
    let from_a_folder: BTreeSet<&str> = paths
        .iter()
        .flat_map(|p| p.match_indices('/').map(|(at, _)| &p[at + 1..]))
        .filter(|rest| is_repository_path(rest))
        .collect();
    let docs: Vec<(&str, String)> = files
        .iter()
        .filter(|(p, _)| p.ends_with(".md"))
        .map(|(p, c)| (*p, String::from_utf8_lossy(c).into_owned()))
        .collect();
    let headings: HashMap<&str, Headings> =
        docs.iter().map(|(p, t)| (*p, Headings::of(t))).collect();
    let mut by_name: BTreeMap<&str, Vec<&Headings>> = BTreeMap::new();
    for (p, _) in &docs {
        by_name.entry(file_name(p)).or_default().push(&headings[p]);
    }

    let mut absent_named: BTreeSet<&str> = BTreeSet::new();
    for (path, text) in &docs {
        let folder = path.rsplit_once('/').map_or("", |(d, _)| d);
        let mut say = |line: usize, what: String| problems.push(format!("{path}:{line}: {what}"));
        for (line, fenced, content) in lines(text) {
            if !fenced {
                for target in link_targets(&without_code(content)) {
                    let (file, anchor) = target.split_once('#').unwrap_or((target, ""));
                    let full = if file.is_empty() {
                        Some((*path).to_owned())
                    } else {
                        join(folder, file)
                    };
                    match full {
                        Some(full) if full.is_empty() || paths.contains(full.as_str()) => {
                            if !anchor.is_empty()
                                && headings
                                    .get(full.as_str())
                                    .is_some_and(|h| !h.anchors.contains(anchor))
                            {
                                say(
                                    line,
                                    format!("no heading of {full} gives the anchor #{anchor}"),
                                );
                            }
                        }
                        _ => say(line, format!("the link target {target} does not exist")),
                    }
                }
            }
            for (file, section) in sections(content) {
                if by_name
                    .get(file_name(file))
                    .is_some_and(|all| all.iter().all(|h| !h.sections.contains(section)))
                {
                    say(line, format!("{file} has no section {section}"));
                }
            }
            for id in ids(content, "DEC-").filter(|id| !decisions.contains(*id)) {
                say(line, format!("DEC-{id} has no row in {DECISIONS}"));
            }
            if is_record(path) {
                continue;
            }
            for id in ids(content, "BC-").filter(|id| !classes.contains(*id)) {
                say(line, format!("BC-{id} is not in {BUG_CLASSES}"));
            }
            for command in words_after(content, "cargo xtask ") {
                if !commands.contains(command) {
                    say(line, format!("cargo xtask {command} is not a command"));
                }
            }
            if fenced {
                continue;
            }
            for span in code_spans(content) {
                let named = span.trim().trim_end_matches('/');
                if !is_repository_path(named)
                    || paths.contains(named)
                    || from_a_folder.contains(named)
                {
                    continue;
                }
                match absent.iter().find(|(p, _)| *p == named) {
                    Some((p, _)) => {
                        absent_named.insert(p);
                    }
                    None => say(line, format!("the path {named} does not exist")),
                }
            }
        }
    }
    for (path, _) in absent {
        if paths.contains(path) {
            problems.push(format!(
                "xtask docrefs.rs: ABSENT_PATHS lists {path}, which exists"
            ));
        } else if !absent_named.contains(path) {
            problems.push(format!(
                "xtask docrefs.rs: ABSENT_PATHS lists {path}, which no document names"
            ));
        }
    }
    problems
}

/// The lines of a document with their number, whether they are in a fenced block (its fences included), and the text.
fn lines(text: &str) -> impl Iterator<Item = (usize, bool, &str)> {
    let mut fence = false;
    text.lines().enumerate().map(move |(i, line)| {
        let marks = line.trim_start().starts_with("```");
        if marks {
            fence = !fence;
        }
        (i + 1, fence || marks, line)
    })
}

/// What the headings of a document give: the anchors as GitHub makes them, and the section numbers.
struct Headings {
    anchors: BTreeSet<String>,
    sections: BTreeSet<String>,
}

impl Headings {
    fn of(text: &str) -> Self {
        let mut anchors = BTreeSet::new();
        let mut sections = BTreeSet::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (_, fenced, line) in lines(text) {
            for id in line.split("<a ").skip(1) {
                if let Some(v) = id
                    .strip_prefix("id=\"")
                    .or_else(|| id.strip_prefix("name=\""))
                {
                    anchors.insert(v.split('"').next().unwrap_or_default().to_owned());
                }
            }
            let title = line.trim_start_matches('#');
            let level = line.len() - title.len();
            if fenced || !(1..=6).contains(&level) || !title.starts_with(' ') {
                continue;
            }
            let title = title.trim().trim_end_matches('#').trim_end();
            let slug = slug(title);
            let n = seen.entry(slug.clone()).or_default();
            anchors.insert(if *n == 0 { slug } else { format!("{slug}-{n}") });
            *n += 1;
            let number = title.split(' ').next().unwrap_or_default();
            let number = number.strip_suffix('.').unwrap_or(number);
            if number.starts_with(|c: char| c.is_ascii_digit()) {
                sections.insert(number.to_owned());
            }
        }
        Self { anchors, sections }
    }
}

/// The anchor GitHub gives a heading: its text in lower case, without punctuation, spaces as hyphens.
fn slug(title: &str) -> String {
    let mut plain = String::new();
    let mut rest = title;
    // A link in a heading counts with its text only.
    while let Some(open) = rest.find('[') {
        let Some((text, after)) = rest[open + 1..].split_once("](") else {
            break;
        };
        let Some((_, after)) = after.split_once(')') else {
            break;
        };
        plain.push_str(&rest[..open]);
        plain.push_str(text);
        rest = after;
    }
    plain.push_str(rest);
    plain
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `relative` seen from `folder`, or `None` when it leaves the repository. The repository itself is "".
fn join(folder: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The text between pairs of backticks.
fn code_spans(line: &str) -> impl Iterator<Item = &str> {
    let pairs = line.matches('`').count() / 2;
    line.split('`').skip(1).step_by(2).take(pairs)
}

/// The line with the text between backticks taken out.
fn without_code(line: &str) -> String {
    let pairs = line.matches('`').count() / 2;
    line.split('`')
        .enumerate()
        .filter(|(i, _)| i % 2 == 0 || *i > 2 * pairs)
        .map(|(_, part)| part)
        .collect::<Vec<_>>()
        .join("``")
}

/// The targets of the inline links of a line that name no other site: `[text](target)`, `[text](target "title")`.
fn link_targets(line: &str) -> Vec<&str> {
    line.split("](")
        .skip(1)
        .filter_map(|after| after.split_once(')'))
        .filter_map(|(target, _)| target.split_whitespace().next())
        .filter(|target| !target.contains(':'))
        .collect()
}

/// The `file.md §x.y` references of a line: the document's name and the section number.
fn sections(line: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    for (at, _) in line.match_indices('§') {
        let after = line[at + '§'.len_utf8()..].trim_start();
        let number = section_number(after);
        let before = line[..at].trim_end().trim_end_matches([',', ')', '`']);
        let start = before
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '-' | '_')))
            .map_or(0, |i| {
                i + before[i..].chars().next().map_or(1, char::len_utf8)
            });
        let file = &before[start..];
        if file.ends_with(".md") && !number.is_empty() {
            found.push((file, number));
        }
    }
    found
}

/// The section number `text` starts with: digits and dots, and one letter of a section such as 11a.
fn section_number(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let number = text[..end].trim_end_matches('.');
    let letter = text[number.len()..].chars().next();
    let next = text[number.len()..].chars().nth(1);
    let lettered = !number.is_empty()
        && letter.is_some_and(|c| c.is_ascii_lowercase())
        && next.is_none_or(|c| !c.is_alphanumeric());
    &text[..number.len() + usize::from(lettered)]
}

fn digits(text: &str) -> &str {
    &text[..text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len())]
}

/// The numbers of the identifiers `<prefix><digits>` of a text, whole words only (`SBC-1` is no `BC-1`).
fn ids<'a>(text: &'a str, prefix: &'a str) -> impl Iterator<Item = &'a str> {
    text.match_indices(prefix).filter_map(move |(at, _)| {
        let word_before = text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after = &text[at + prefix.len()..];
        let id = digits(after);
        let word_after = after[id.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        (!word_before && !word_after && !id.is_empty()).then_some(id)
    })
}

/// The lower-case word after each `prefix` of a line (a placeholder such as `<command>` gives none).
fn words_after<'a>(line: &'a str, prefix: &'a str) -> impl Iterator<Item = &'a str> {
    line.match_indices(prefix)
        .map(move |(at, _)| {
            let after = &line[at + prefix.len()..];
            &after[..after
                .find(|c: char| !(c.is_ascii_lowercase() || c == '-'))
                .unwrap_or(after.len())]
        })
        .filter(|w| !w.is_empty())
}

/// The commands of `cargo xtask`: the names its `match` takes.
fn commands(main: &str) -> BTreeSet<String> {
    main.split("Some(\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .filter(|s| !s.starts_with('-'))
        .map(str::to_owned)
        .collect()
}

/// Whether a code span is a path of this repository written out: from a top folder, no placeholder, no wildcard.
fn is_repository_path(span: &str) -> bool {
    span.split_once('/')
        .is_some_and(|(top, _)| TOP_FOLDERS.contains(&top))
        && span
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "| ID | Decision |\n|---|---|\n| DEC-1 | The first. |\n";
    const CLASSES: &str = "### BC-7 A class\n\nBC-8 was given up.\n";
    const MAIN: &str = "match a {\n    Some(\"check\") => 1,\n    Some(\"--message\") => 2,\n}\n";

    /// The problems of a repository that holds the three files every check reads, `docs/a.md` with `text`, and
    /// `docs/b.md`.
    fn found(text: &str) -> Vec<String> {
        found_in("docs/a.md", text, &[])
    }

    fn found_in(path: &str, text: &str, absent: &[(&str, &str)]) -> Vec<String> {
        let b = "# B\n\n## 2. Two words\n\n### 2.1 `Code`, more\n\n## Again\n\n## Again\n\n```\n# Not a heading\n```\n";
        problems_in(
            &[
                (DECISIONS, LOG.as_bytes()),
                (BUG_CLASSES, CLASSES.as_bytes()),
                (COMMANDS, MAIN.as_bytes()),
                ("docs/b.md", b.as_bytes()),
                ("crates/one/tests/c.rs", b""),
                (path, text.as_bytes()),
            ],
            absent,
        )
    }

    #[test]
    fn references_that_exist_are_no_problem() {
        let text = "See [b](b.md), [two](b.md#2-two-words), [code](b.md#21-code-more), [again](b.md#again-1),\n\
             [the folder](../xtask/src), [the top](../), [here](#own), [a site](https://example.org/none.md) and\n\
             [b.md](b.md) §2.1, `b.md` §2, DEC-1, BC-7, BC-8, `cargo xtask check --full`, `cargo xtask <command>`,\n\
             `docs/b.md`, `xtask/src/`, `crates/*/src`, `docs/<name>.md`, `tests/c.rs`.\n\n## Own\n";
        assert_eq!(found(text), Vec::<String>::new());
    }

    #[test]
    fn each_reference_that_does_not_exist_is_named_with_its_line() {
        for (text, problem) in [
            ("[x](c.md)", "the link target c.md does not exist"),
            (
                "[x](../../c.md)",
                "the link target ../../c.md does not exist",
            ),
            (
                "[x](b.md#2-two-word)",
                "no heading of docs/b.md gives the anchor #2-two-word",
            ),
            (
                "[x](b.md#not-a-heading)",
                "no heading of docs/b.md gives the anchor #not-a-heading",
            ),
            (
                "[x](#none)",
                "no heading of docs/a.md gives the anchor #none",
            ),
            ("[b.md](b.md) §3", "b.md has no section 3"),
            ("`docs/b.md` §2.2", "docs/b.md has no section 2.2"),
            ("DEC-2", "DEC-2 has no row in docs/decisions.md"),
            ("BC-9", "BC-9 is not in docs/dev/bug-classes.md"),
            ("`cargo xtask chek`", "cargo xtask chek is not a command"),
            ("`docs/c.md`", "the path docs/c.md does not exist"),
            ("`tests/d.rs`", "the path tests/d.rs does not exist"),
        ] {
            assert_eq!(
                found(&format!("\n{text}\n")),
                [format!("docs/a.md:2: {problem}")],
                "{text}"
            );
        }
    }

    #[test]
    fn a_command_in_a_fenced_block_is_checked_and_a_link_there_is_not() {
        assert_eq!(
            found("```\ncargo xtask chek\n[x](c.md)\n```\n"),
            ["docs/a.md:2: cargo xtask chek is not a command"]
        );
    }

    #[test]
    fn a_dated_record_keeps_a_path_and_a_command_of_its_day_and_its_links_are_checked() {
        let text = "`docs/c.md`, `cargo xtask chek`, BC-9, [x](c.md)\n";
        assert_eq!(
            found_in("docs/dev/reviews/a.md", text, &[]),
            ["docs/dev/reviews/a.md:1: the link target c.md does not exist"]
        );
    }

    #[test]
    fn a_listed_absent_path_is_accepted_and_a_stale_entry_is_refused() {
        let absent = [("docs/c.md", "not written yet")];
        assert_eq!(
            found_in("docs/a.md", "`docs/c.md`\n", &absent),
            Vec::<String>::new()
        );
        assert_eq!(
            found_in("docs/a.md", "nothing\n", &absent),
            ["xtask docrefs.rs: ABSENT_PATHS lists docs/c.md, which no document names"]
        );
        assert_eq!(
            found_in("docs/a.md", "nothing\n", &[("docs/b.md", "")]),
            ["xtask docrefs.rs: ABSENT_PATHS lists docs/b.md, which exists"]
        );
    }

    #[test]
    fn a_missing_source_of_the_check_is_a_problem() {
        assert_eq!(
            problems_in(
                &[(DECISIONS, LOG.as_bytes()), (COMMANDS, MAIN.as_bytes())],
                &[]
            ),
            ["docs/dev/bug-classes.md is missing: the documents are checked with it"]
        );
    }

    #[test]
    fn a_section_number_ends_before_its_punctuation() {
        for (text, number) in [
            ("2.1, more", "2.1"),
            ("14.", "14"),
            ("11a)", "11a"),
            ("3 and", "3"),
            ("3rd", "3"),
            ("x", ""),
        ] {
            assert_eq!(section_number(text), number, "{text}");
        }
    }
}
