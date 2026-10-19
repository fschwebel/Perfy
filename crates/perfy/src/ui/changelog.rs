//! The in-app changelog (item 27, docs/design/ui.md section 3.9): `CHANGELOG.md` compiled into the window and shown
//! under Settings, About, newest first. There is no network access: the text is the file of the repository root at
//! build time.
//!
//! The format is the one `xtask/src/changelog.rs` checks when it builds a package (xtask uses the standard library
//! only and is not a dependency of the window, so this is a copy of its grammar, kept honest by the tests below, which
//! parse the real file): `# Changelog`, free intro lines, then entries headed `## Unreleased` (at most one, first)
//! or `## <x.y.z> - <yyyy-mm-dd>`, each with an optional one-line summary and bullets `- text` whose continuation
//! lines are indented by two spaces. Unlike xtask, the window never refuses a file: a line it does not understand is
//! skipped (AGENTS.md section 15).

/// The changelog of the repository root, as compiled.
pub const TEXT: &str = include_str!("../../../../CHANGELOG.md");

/// One entry of the changelog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `None` for the `Unreleased` entry.
    pub version: Option<String>,
    /// `yyyy-mm-dd` (the build date, UTC); `None` for `Unreleased`.
    pub date: Option<String>,
    /// The optional one-line summary under the heading.
    pub summary: Option<String>,
    pub bullets: Vec<String>,
}

impl Entry {
    /// The heading as written: `0.1.233 - 2026-10-05`, `0.1.233` without a date, or `Unreleased`.
    pub fn heading(&self) -> String {
        match (&self.version, &self.date) {
            (Some(v), Some(d)) => format!("{v} - {d}"),
            (Some(v), None) => v.clone(),
            (None, _) => "Unreleased".to_owned(),
        }
    }

    /// Whether this is an `Unreleased` entry that holds no change: no bullet, or only the placeholder "- Nothing yet."
    /// that `cargo xtask changelog` (1 to 12 bullets) needs between two releases. It says nothing to a user, and a
    /// release package, built after the bullets moved into the version's entry, ends with exactly this entry.
    pub fn is_placeholder(&self) -> bool {
        self.version.is_none()
            && self.summary.is_none()
            && self.bullets.iter().all(|b| {
                b.trim()
                    .trim_end_matches('.')
                    .trim_end()
                    .eq_ignore_ascii_case("nothing yet")
            })
    }
}

/// `x.y.z` as numbers, `None` for anything else.
fn version_key(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.split('.').map(|p| p.parse::<u32>().ok());
    let key = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(key)
}

/// Parses `text` into its entries, newest first: `Unreleased`, then by falling version (the file is written in that
/// order; the sort keeps the window right if it is not). Never fails.
pub fn parse(text: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut open_bullet = false;
    for raw in text.lines().skip(1) {
        let line = raw.trim_end();
        if let Some(h) = line.strip_prefix("## ") {
            open_bullet = false;
            let h = h.trim();
            let (version, date) = if h == "Unreleased" {
                (None, None)
            } else if let Some((v, d)) = h.split_once(" - ") {
                (Some(v.trim().to_owned()), Some(d.trim().to_owned()))
            } else {
                (Some(h.to_owned()), None)
            };
            entries.push(Entry {
                version,
                date,
                summary: None,
                bullets: Vec::new(),
            });
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            continue; // the intro before the first entry
        };
        if line.is_empty() {
            open_bullet = false;
        } else if let Some(b) = line.strip_prefix("- ") {
            entry.bullets.push(b.trim().to_owned());
            open_bullet = true;
        } else if let Some(c) = line.strip_prefix("  ") {
            if let (true, Some(last)) = (open_bullet, entry.bullets.last_mut()) {
                last.push(' ');
                last.push_str(c.trim());
            }
        } else if entry.bullets.is_empty() && entry.summary.is_none() {
            entry.summary = Some(line.trim().to_owned());
        }
    }
    entries.retain(|e| !e.bullets.is_empty() || e.summary.is_some());
    entries.sort_by_key(|e| {
        std::cmp::Reverse(match &e.version {
            None => (u32::MAX, u32::MAX, u32::MAX),
            Some(v) => version_key(v).unwrap_or((0, 0, 0)),
        })
    });
    entries
}

/// The entries `parse` gave, without an `Unreleased` entry that holds no change ([`Entry::is_placeholder`]): the
/// About page shows no empty section. An `Unreleased` entry with changes stays: the window cannot tell a release
/// package from a development one (both are release-profile builds), and a release is built after those changes
/// moved into the version's entry (`cargo xtask msi --version` needs it), so a release never has any.
pub fn shown(entries: Vec<Entry>) -> Vec<Entry> {
    entries
        .into_iter()
        .filter(|e| !e.is_placeholder())
        .collect()
}

/// The entries of the compiled changelog to show, newest first.
pub fn entries() -> Vec<Entry> {
    shown(parse(TEXT))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Changelog\n\nIntro text.\n\n## Unreleased\n\n- First change that is long enough to\n  continue on a second line.\n- Second change.\n\n## 0.2.0 - 2026-10-20\n\nA summary line.\n\n- One.\n- Two.\n- Three.\n\n## 0.10.0 - 2026-11-01\n\n- Newer by number, written lower.\n";

    #[test]
    fn the_grammar_gives_entries_newest_first_with_continuations_and_summaries() {
        let e = parse(SAMPLE);
        let headings: Vec<String> = e.iter().map(Entry::heading).collect();
        assert_eq!(
            headings,
            ["Unreleased", "0.10.0 - 2026-11-01", "0.2.0 - 2026-10-20"]
        );
        assert_eq!(
            e[0].bullets,
            [
                "First change that is long enough to continue on a second line.",
                "Second change."
            ]
        );
        assert_eq!(e[2].summary.as_deref(), Some("A summary line."));
        assert_eq!(e[2].bullets.len(), 3);
    }

    /// ABOUT-UNRELEASED: the placeholder between two releases is not shown; changes are, and so is every release.
    #[test]
    fn an_unreleased_entry_without_a_change_is_not_shown() {
        let released = "## 0.2.0 - 2026-10-20\n\n- One.\n- Two.\n- Three.\n";
        for placeholder in ["- Nothing yet.", "- Nothing yet", "-   nothing YET.  "] {
            let text = format!("# Changelog\n\n## Unreleased\n\n{placeholder}\n\n{released}");
            let all = parse(&text);
            assert!(all[0].is_placeholder(), "{placeholder}");
            let shown = shown(all);
            let headings: Vec<String> = shown.iter().map(Entry::heading).collect();
            assert_eq!(headings, ["0.2.0 - 2026-10-20"], "{placeholder}");
        }
        let only_unreleased = "# Changelog\n\n## Unreleased\n\n- Nothing yet.\n";
        assert!(shown(parse(only_unreleased)).is_empty());
        let with_changes =
            format!("# Changelog\n\n## Unreleased\n\n- Nothing yet.\n- A change.\n\n{released}");
        assert_eq!(shown(parse(&with_changes)).len(), 2, "a real change stays");
        let sample = shown(parse(SAMPLE));
        assert_eq!(sample[0].heading(), "Unreleased");
        // Only Unreleased can be a placeholder: a release that says so is shown.
        let release = "# Changelog\n\n## 0.1.1 - 2026-10-01\n\n- Nothing yet.\n";
        assert_eq!(shown(parse(release)).len(), 1);
    }

    #[test]
    fn any_text_parses_without_failing() {
        assert!(parse("").is_empty());
        assert!(parse("# Changelog\n").is_empty());
        let junk =
            "# x\n## \n## a - b - c\n  stray\n- \n\u{0}\u{1}### deep\n- orphan\n## 1.2\n- ok\n";
        let e = parse(junk);
        assert!(e.iter().any(|e| e.bullets.iter().any(|b| b == "ok")));
    }

    /// The compiled file follows the rules `cargo xtask changelog` enforces, so that the window shows what a release
    /// build checked.
    #[test]
    fn the_compiled_changelog_is_newest_first_and_plain() {
        let e = entries();
        assert!(!e.is_empty(), "the compiled changelog has entries");
        let mut previous: Option<(u32, u32, u32)> = None;
        for entry in &e {
            assert!(!entry.bullets.is_empty(), "{}", entry.heading());
            for text in entry.bullets.iter().chain(entry.summary.iter()) {
                assert!(
                    text.bytes().all(|b| (0x20..0x7f).contains(&b)),
                    "printable ASCII: {text}"
                );
            }
            if let Some(v) = &entry.version {
                let key = version_key(v).unwrap_or_else(|| panic!("version {v}"));
                assert!(previous.is_none_or(|p| key < p), "{v} falls");
                previous = Some(key);
                assert!(entry.date.is_some(), "{v} has a date");
            }
        }
        assert!(
            e.iter().filter(|e| e.version.is_none()).count() <= 1,
            "one Unreleased entry"
        );
    }
}
