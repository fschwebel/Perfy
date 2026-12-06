//! `cargo xtask changelog`: the user-facing changelog (`CHANGELOG.md`, item 27, ui.md section 3.9).
//!
//! The file lists the main changes per bundled release (MSI version), newest first, in plain user language. This
//! module owns its format ([`parse`]), the rule that a release build needs an entry ([`require`], called by
//! `cargo xtask msi --version <x.y.z>`) and the draft of the next entry from the commits since the previous release
//! (`cargo xtask changelog --draft`). The previous release is the last row of `docs/dev/releases.tsv`.
//!
//! The file stays ASCII (the window draws it with its built-in fonts) and carries no item IDs.

use crate::msi;
use std::path::Path;

/// The changelog, relative to the repository root.
pub const FILE: &str = "CHANGELOG.md";
/// The releases register (`version<TAB>build date<TAB>stamped commit`), relative to the repository root.
pub const RELEASES: &str = "docs/dev/releases.tsv";

/// Bullets per released entry; an `Unreleased` entry may grow up to [`UNRELEASED_MAX_BULLETS`].
pub const MIN_BULLETS: usize = 1;
pub const MAX_BULLETS: usize = 10;
pub const UNRELEASED_MAX_BULLETS: usize = 12;
/// Characters of one bullet or summary line once joined.
pub const MAX_TEXT: usize = 300;

/// Product and hardware names that look like item IDs (letters then digits) and are allowed in the text.
const ID_LOOKALIKES: [&str; 5] = ["DDR4", "DDR5", "SPD5118", "USB3", "USB4"];

/// One entry of the changelog.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    /// `None` for the `Unreleased` entry.
    pub version: Option<String>,
    /// `yyyy-mm-dd` (the build date, UTC); `None` for `Unreleased`.
    pub date: Option<String>,
    /// The optional one-line summary under the heading.
    pub summary: Option<String>,
    pub bullets: Vec<String>,
}

fn version_key(v: &str) -> Option<(u32, u32, u32)> {
    if !msi::valid_version(v) {
        return None;
    }
    let mut it = v.split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// `yyyy-mm-dd` with a month 1-12 and a day 1-31.
fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse::<u32>().ok())
    };
    matches!(
        (num(&d[..4]), num(&d[5..7]), num(&d[8..])),
        (Some(Some(y)), Some(Some(m)), Some(Some(day))) if y >= 2026 && (1..=12).contains(&m) && (1..=31).contains(&day)
    )
}

/// True for a word shaped like a planning ID (`M5.12`, `BC-285`, `DEC-130`, `MSI-T16`, `D2`): letters, an optional
/// dash, an optional capital, then a digit. The changelog speaks to users and carries none.
pub fn looks_like_item_id(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if ID_LOOKALIKES.contains(&word) {
        return false;
    }
    let b = word.as_bytes();
    let prefix = b.iter().take_while(|c| c.is_ascii_uppercase()).count();
    if !(1..=5).contains(&prefix) {
        return false;
    }
    let mut rest = &b[prefix..];
    if let [b'-', tail @ ..] = rest {
        rest = tail;
        if let [c, tail @ ..] = rest
            && c.is_ascii_uppercase()
        {
            rest = tail;
        }
    }
    match rest.split_first() {
        Some((d, tail)) if d.is_ascii_digit() => {
            let mut previous = *d;
            tail.iter().all(|&c| {
                let ok = c.is_ascii_digit()
                    || c.is_ascii_lowercase()
                    || c == b'.'
                    || c == b'-'
                    || (c.is_ascii_uppercase() && previous == b'-');
                previous = c;
                ok
            })
        }
        _ => false,
    }
}

/// Parses and validates the changelog; the problems are returned with their line numbers.
///
/// Grammar: `# Changelog`, free intro lines, then entries headed `## Unreleased` (at most one, first) or
/// `## <x.y.z> - <yyyy-mm-dd>` with strictly falling versions and non-rising dates; each entry has an optional
/// one-line summary and 1 to 10 bullets (`Unreleased`: 1 to 12) `- text`, whose continuation lines are indented by
/// two spaces. Text is printable ASCII without item IDs.
pub fn parse(text: &str) -> Result<Vec<Entry>, Vec<String>> {
    let mut problems = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    let mut open_bullet = false;
    let mut seen_title = false;
    let mut heading_lines: Vec<usize> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        if let Some(pos) = raw.bytes().position(|b| !(0x20..0x7f).contains(&b)) {
            problems.push(format!(
                "{FILE}:{n}:{}: only printable ASCII is allowed (the window draws the file with its built-in fonts)",
                pos + 1
            ));
            continue;
        }
        if n == 1 {
            if raw != "# Changelog" {
                problems.push(format!("{FILE}:1: the file starts with `# Changelog`"));
            }
            seen_title = true;
            continue;
        }
        if raw.trim_end() != raw {
            problems.push(format!("{FILE}:{n}: trailing space"));
        }
        let line = raw.trim_end();
        if let Some(h) = line.strip_prefix("## ") {
            open_bullet = false;
            let (version, date) = if h == "Unreleased" {
                (None, None)
            } else if let Some((v, d)) = h.split_once(" - ") {
                if version_key(v).is_none() || !valid_date(d) {
                    problems.push(format!(
                        "{FILE}:{n}: heading {h:?} is not `<x.y.z> - <yyyy-mm-dd>` or `Unreleased`"
                    ));
                }
                (Some(v.to_owned()), Some(d.to_owned()))
            } else {
                problems.push(format!(
                    "{FILE}:{n}: heading {h:?} is not `<x.y.z> - <yyyy-mm-dd>` or `Unreleased`"
                ));
                (Some(h.to_owned()), None)
            };
            entries.push(Entry {
                version,
                date,
                summary: None,
                bullets: Vec::new(),
            });
            heading_lines.push(n);
            continue;
        }
        if line.starts_with('#') {
            problems.push(format!("{FILE}:{n}: only `## ` headings are allowed"));
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            continue; // intro text before the first entry
        };
        if line.is_empty() {
            open_bullet = false;
            continue;
        }
        if let Some(b) = line.strip_prefix("- ") {
            entry.bullets.push(b.to_owned());
            open_bullet = true;
        } else if let Some(c) = line.strip_prefix("  ") {
            match (open_bullet, entry.bullets.last_mut()) {
                (true, Some(last)) => {
                    last.push(' ');
                    last.push_str(c.trim_start());
                }
                _ => problems.push(format!(
                    "{FILE}:{n}: an indented line must continue a bullet"
                )),
            }
        } else if entry.bullets.is_empty() && entry.summary.is_none() {
            entry.summary = Some(line.to_owned());
        } else {
            problems.push(format!(
                "{FILE}:{n}: text under an entry is one summary line before the bullets, then bullets"
            ));
        }
    }
    if !seen_title {
        problems.push(format!("{FILE}: empty file"));
    }
    entry_problems(&entries, &heading_lines, &mut problems);
    if problems.is_empty() {
        Ok(entries)
    } else {
        Err(problems)
    }
}

fn entry_problems(entries: &[Entry], lines: &[usize], problems: &mut Vec<String>) {
    let mut previous: Option<(&Entry, (u32, u32, u32))> = None;
    for (idx, e) in entries.iter().enumerate() {
        let n = lines.get(idx).copied().unwrap_or(0);
        let name = e.version.as_deref().unwrap_or("Unreleased");
        let (min, max) = if e.version.is_some() {
            (MIN_BULLETS, MAX_BULLETS)
        } else {
            (1, UNRELEASED_MAX_BULLETS)
        };
        if !(min..=max).contains(&e.bullets.len()) {
            problems.push(format!(
                "{FILE}:{n}: entry {name} has {} bullets, {min} to {max} expected",
                e.bullets.len()
            ));
        }
        for text in e.bullets.iter().chain(e.summary.iter()) {
            if text.len() > MAX_TEXT {
                problems.push(format!(
                    "{FILE}:{n}: entry {name} has a line of {} characters, at most {MAX_TEXT}",
                    text.len()
                ));
            }
            if let Some(w) = text.split_whitespace().find(|w| looks_like_item_id(w)) {
                problems.push(format!(
                    "{FILE}:{n}: entry {name} mentions {w:?}, which looks like an item ID; write what the user sees"
                ));
            }
        }
        match (&e.version, previous) {
            (None, _) if idx != 0 => {
                problems.push(format!("{FILE}:{n}: Unreleased must be the first entry"));
            }
            (Some(v), prev) => {
                if let Some(key) = version_key(v) {
                    if let Some((p, pkey)) = prev {
                        if key >= pkey {
                            problems.push(format!(
                                "{FILE}:{n}: version {v} must be lower than the entry above it (newest first)"
                            ));
                        }
                        if let (Some(d), Some(pd)) = (&e.date, &p.date)
                            && d > pd
                        {
                            problems.push(format!(
                                "{FILE}:{n}: date {d} is later than the entry above it (newest first)"
                            ));
                        }
                    }
                    previous = Some((e, key));
                }
            }
            (None, _) => {}
        }
    }
}

/// True when `entries` has the released entry for `version` (an `Unreleased` entry never counts).
/// The gate's changelog step (item 230, a quick step): `CHANGELOG.md` parses and follows its rules, the release
/// register parses, and every registered release has its entry or a summary that names it.
pub fn problems(repo: &Path) -> Vec<String> {
    let text = match std::fs::read_to_string(repo.join(FILE)) {
        Ok(t) => t,
        Err(e) => return vec![format!("{FILE}: {e}")],
    };
    let entries = match parse(&text) {
        Ok(e) => e,
        Err(p) => return p,
    };
    let register = match std::fs::read_to_string(repo.join(RELEASES)) {
        Ok(t) => t,
        Err(e) => return vec![format!("{RELEASES}: {e}")],
    };
    let releases = match parse_releases(&register) {
        Ok(r) => r,
        Err(e) => return vec![e],
    };
    releases
        .iter()
        .filter(|r| {
            !has_release(&entries, &r.version)
                && !entries
                    .iter()
                    .any(|e| e.summary.as_deref().is_some_and(|s| s.contains(&r.version)))
        })
        .map(|r| {
            format!(
                "release {} has no entry or summary mention in {FILE}",
                r.version
            )
        })
        .collect()
}

pub fn has_release(entries: &[Entry], version: &str) -> bool {
    entries
        .iter()
        .any(|e| e.version.as_deref() == Some(version))
}

/// Why a release build of `version` is refused (`Err`), from the changelog text.
pub fn require(text: &str, version: &str) -> Result<(), String> {
    let entries = parse(text).map_err(|p| format!("{FILE} is not valid:\n  {}", p.join("\n  ")))?;
    if has_release(&entries, version) {
        Ok(())
    } else {
        Err(format!(
            "{FILE} has no entry for version {version} (an Unreleased entry does not count): run `cargo xtask changelog \
             --draft --version {version}`, write the entry in user language and rename Unreleased"
        ))
    }
}

/// A row of the releases register.
#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub commit: String,
}

/// Parses `docs/dev/releases.tsv`: `#` comments, blank lines and rows `version<TAB>date<TAB>commit`.
pub fn parse_releases(text: &str) -> Result<Vec<Release>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let [version, date, commit] = f[..] else {
            return Err(format!(
                "{RELEASES}:{}: expected version, date and commit",
                i + 1
            ));
        };
        let hex = commit.len() == 7
            && commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if version_key(version).is_none() || !valid_date(date) || !hex {
            return Err(format!("{RELEASES}:{}: malformed row {line:?}", i + 1));
        }
        out.push(Release {
            version: version.to_owned(),
            date: date.to_owned(),
            commit: commit.to_owned(),
        });
    }
    Ok(out)
}

/// The latest release below `before` (any, when `None`).
pub fn previous_release<'a>(releases: &'a [Release], before: Option<&str>) -> Option<&'a Release> {
    let limit = before.and_then(version_key);
    releases
        .iter()
        .filter(|r| match (version_key(&r.version), limit) {
            (Some(k), Some(l)) => k < l,
            (Some(_), None) => true,
            (None, _) => false,
        })
        .max_by_key(|r| version_key(&r.version))
}

/// The draft groups, in the order they are printed.
pub const GROUPS: [&str; 7] = [
    "Window",
    "Advice and analysis",
    "Data collection and storage",
    "Installer and updates",
    "Security and hardening",
    "Other",
    "Records and process (usually left out)",
];

/// The draft group of a commit subject, from its leading item ID. The grouping is a convenience for the editor.
pub fn group_of(subject: &str) -> &'static str {
    let id = subject.split_whitespace().next().unwrap_or("");
    let has = |prefixes: &[&str]| prefixes.iter().any(|p| id.starts_with(p));
    if has(&[
        "PROGRESS", "DEC-", "N1", "N2", "CR-", "SG", "R2", "R1", "docs", "Docs",
    ]) {
        GROUPS[6]
    } else if has(&[
        "M5",
        "UIR",
        "UI-",
        "LUI",
        "LA-",
        "TL-",
        "HIST",
        "CPU-",
        "BUSY",
        "NVML",
        "FAULTS",
        "GPU-ORDER",
        "NOW-",
        "T1",
    ]) {
        GROUPS[0]
    } else if has(&["M6", "M7", "ADV", "SOC", "D5", "D2", "AI-", "AI."]) {
        GROUPS[1]
    } else if has(&["M3b", "MSI", "U0", "BC-185"]) {
        GROUPS[3]
    } else if has(&[
        "M0b", "IMPL", "PRIV", "R-FOLLOW", "T5", "B1", "BC-68", "BC-74",
    ]) {
        GROUPS[4]
    } else if has(&[
        "M1", "M2", "M4", "M8", "M9", "V5", "STRESS", "LOAD", "PROC", "DB-", "T3", "T4",
    ]) {
        GROUPS[2]
    } else {
        GROUPS[5]
    }
}

/// The draft entry printed by `cargo xtask changelog --draft`: the heading, placeholder bullets and the source
/// commits grouped for the editor. Not valid changelog text on purpose (the editor writes the bullets).
pub fn render_draft(
    version: &str,
    date: &str,
    since: &str,
    commits: &[(String, String)],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("## {version} - {date}\n\n"));
    out.push_str(&format!(
        "- (write {MIN_BULLETS} to {MAX_BULLETS} bullets in user language: what the window shows or gains, no item IDs)\n\n"
    ));
    out.push_str(&format!(
        "Source: {} commit(s) since {since}, grouped for the editor. Items are listed with their IDs so the editor can\n\
         look them up in docs/dev/PROGRESS.md; they must not appear in the entry.\n",
        commits.len()
    ));
    for g in GROUPS {
        let rows: Vec<&(String, String)> =
            commits.iter().filter(|(_, s)| group_of(s) == g).collect();
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!("\n### {g} ({})\n", rows.len()));
        for (hash, subject) in rows {
            out.push_str(&format!("  {hash} {subject}\n"));
        }
    }
    out
}

/// `yyyy-mm-dd` (UTC) of a Unix time.
pub fn utc_date(secs: u64) -> String {
    let (y, m, d) = civil(secs);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The UTC civil date (year, month 1-12, day 1-31) of `secs` after the Unix epoch.
pub fn civil(secs: u64) -> (i64, i64, i64) {
    // Howard Hinnant's civil_from_days.
    let z = i64::try_from(secs / 86_400).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

struct DraftOptions {
    since: Option<String>,
    version: Option<String>,
}

fn parse_args(args: &[String]) -> Result<DraftOptions, String> {
    let mut o = DraftOptions {
        since: None,
        version: None,
    };
    let mut it = args.iter();
    let mut draft = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--draft" => draft = true,
            "--since" => o.since = Some(it.next().ok_or("--since needs a commit")?.clone()),
            "--version" => {
                let v = it.next().ok_or("--version needs x.y.z")?;
                if !msi::valid_version(v) {
                    return Err(format!("--version {v} is not x.y.z within 255.255.65535"));
                }
                o.version = Some(v.clone());
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if !draft {
        return Err("usage: changelog --draft [--version x.y.z] [--since <commit>]".into());
    }
    Ok(o)
}

fn git_lines(repo: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    let out = crate::gaterun::output_within(
        crate::gitcmd::git(repo).args(args),
        crate::gaterun::SHORT_LIMIT,
    )
    .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {} failed", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect())
}

fn run_inner(args: &[String]) -> Result<(), String> {
    let o = parse_args(args)?;
    let repo = crate::repo_root();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (version, explicit) = match o.version {
        Some(v) => (v, true),
        None => (
            // 287: the heading goes in the "Prepare" commit, one more than HEAD's count.
            msi::prepare_version_in(&repo, env!("CARGO_PKG_VERSION"), now)?,
            false,
        ),
    };
    let since = match o.since {
        Some(s) => s,
        None => {
            let text = std::fs::read_to_string(repo.join(RELEASES))
                .map_err(|e| format!("{RELEASES}: {e}"))?;
            let releases = parse_releases(&text)?;
            previous_release(&releases, Some(&version))
                .ok_or_else(|| {
                    format!("{RELEASES} has no release below {version}: pass --since <commit>")
                })?
                .commit
                .clone()
        }
    };
    let range = format!("{since}..HEAD");
    let commits: Vec<(String, String)> = git_lines(
        &repo,
        &["log", "--no-merges", "--reverse", "--format=%h %s", &range],
    )?
    .into_iter()
    .filter_map(|l| l.split_once(' ').map(|(h, s)| (h.to_owned(), s.to_owned())))
    .collect();
    print!(
        "{}",
        render_draft(&version, &utc_date(now), &since, &commits)
    );
    if !explicit {
        println!(
            "\nNote: {version} is the version a default `cargo xtask msi` would get now; it moves on once a release of this month is registered. \
             Pass --version {version} to both commands for a release."
        );
    }
    Ok(())
}

pub fn run(args: &[String]) -> bool {
    match run_inner(args) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("changelog: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "\
# Changelog

Intro line.

## Unreleased

- First change.

## 0.1.234 - 2026-10-12

Summary line.

- One.
- Two
  wrapped.
- Three.

## 0.1.233 - 2026-10-10

- A.
- B.
- C.
";

    fn problems(text: &str) -> Vec<String> {
        parse(text).err().unwrap_or_default()
    }

    #[test]
    fn a_well_formed_changelog_parses_with_summaries_and_wrapped_bullets() {
        let entries = parse(GOOD).expect("valid");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].version, None);
        assert_eq!(entries[1].summary.as_deref(), Some("Summary line."));
        assert_eq!(entries[1].bullets[1], "Two wrapped.");
        assert_eq!(entries[2].date.as_deref(), Some("2026-10-10"));
    }

    #[test]
    fn the_committed_changelog_is_valid_and_its_releases_are_registered() {
        let repo = crate::repo_root();
        let text = std::fs::read_to_string(repo.join(FILE)).expect("CHANGELOG.md exists");
        let entries = parse(&text).unwrap_or_else(|p| panic!("{}", p.join("\n")));
        let register = std::fs::read_to_string(repo.join(RELEASES)).expect("releases.tsv exists");
        let releases = parse_releases(&register).expect("valid register");
        for r in &releases {
            assert!(
                has_release(&entries, &r.version)
                    || entries
                        .iter()
                        .any(|e| e.summary.as_deref().is_some_and(|s| s.contains(&r.version))),
                "release {} has no entry or summary mention",
                r.version
            );
        }
    }

    #[test]
    fn a_release_needs_its_own_entry_and_unreleased_does_not_count() {
        assert!(require(GOOD, "0.1.234").is_ok());
        let missing = require(GOOD, "0.1.235").expect_err("no entry");
        assert!(
            missing.contains("no entry for version 0.1.235"),
            "{missing}"
        );
        let unreleased = "# Changelog\n\n## Unreleased\n\n- Only this.\n";
        assert!(require(unreleased, "0.1.235").is_err());
        // An entry with no bullet is not a release entry; one bullet is enough.
        assert!(require("# Changelog\n\n## 0.1.1 - 2026-10-01\n\n", "0.1.1").is_err());
        assert!(require("# Changelog\n\n## 0.1.1 - 2026-10-01\n\n- x\n", "0.1.1").is_ok());
    }

    #[test]
    fn versions_must_fall_dates_must_not_rise_and_unreleased_comes_first() {
        let up = GOOD.replace("## 0.1.233 - 2026-10-10", "## 0.1.235 - 2026-10-10");
        assert!(
            problems(&up)
                .iter()
                .any(|p| p.contains("lower than the entry above"))
        );
        let later = GOOD.replace("0.1.233 - 2026-10-10", "0.1.233 - 2026-10-13");
        assert!(
            problems(&later)
                .iter()
                .any(|p| p.contains("later than the entry above"))
        );
        let late_unreleased =
            "# Changelog\n\n## 0.1.2 - 2026-10-02\n\n- a\n- b\n- c\n\n## Unreleased\n\n- d\n";
        assert!(
            problems(late_unreleased)
                .iter()
                .any(|p| p.contains("Unreleased must be the first"))
        );
    }

    #[test]
    fn bullet_counts_headings_and_characters_are_checked() {
        let release = |n: usize| {
            let bullets: String = (0..n).map(|i| format!("- b{i}\n")).collect();
            format!("# Changelog\n\n## 0.1.2 - 2026-10-02\n\n{bullets}")
        };
        assert!(
            problems(&release(0))
                .iter()
                .any(|p| p.contains("has 0 bullets, 1 to 10"))
        );
        assert!(
            problems(&release(11))
                .iter()
                .any(|p| p.contains("has 11 bullets, 1 to 10"))
        );
        for n in [1, 10] {
            assert!(
                problems(&release(n)).iter().all(|p| !p.contains("bullets")),
                "{n} bullets"
            );
        }
        let bad_heading = "# Changelog\n\n## Version 2\n\n- a\n- b\n- c\n";
        assert!(
            problems(bad_heading)
                .iter()
                .any(|p| p.contains("is not `<x.y.z>"))
        );
        let non_ascii = "# Changelog\n\n## Unreleased\n\n- caf\u{e9}\n";
        assert!(
            problems(non_ascii)
                .iter()
                .any(|p| p.contains("printable ASCII"))
        );
        let wrong_title = "Changelog\n";
        assert!(
            problems(wrong_title)
                .iter()
                .any(|p| p.contains("starts with `# Changelog`"))
        );
        let long = format!(
            "# Changelog\n\n## Unreleased\n\n- {}\n",
            "x".repeat(MAX_TEXT + 1)
        );
        assert!(
            problems(&long)
                .iter()
                .any(|p| p.contains("characters, at most"))
        );
    }

    #[test]
    fn item_ids_are_refused_and_hardware_names_are_not() {
        for id in [
            "M5.12",
            "BC-285",
            "DEC-130",
            "MSI-T16",
            "D2",
            "UIR-38",
            "SG5",
            "(R28b-F01)",
            "T5-F05,",
        ] {
            assert!(looks_like_item_id(id), "{id}");
        }
        for ok in [
            "DDR5", "SPD5118", "0.1.233", "GPU", "CPU", "4K", "x86-64", "Ryzen", "NVMe", "AMD",
            "1.30", "V.", "X3D",
        ] {
            assert!(!looks_like_item_id(ok), "{ok}");
        }
        let text = "# Changelog\n\n## Unreleased\n\n- Fixes the table (UIR-38).\n";
        assert!(
            problems(text)
                .iter()
                .any(|p| p.contains("looks like an item ID"))
        );
    }

    #[test]
    fn the_releases_register_gives_the_previous_release() {
        let text = "# comment\n\n0.1.86\t2026-10-04\tc15c470\n0.1.233\t2026-10-10\t9c1c2b3\n0.1.134\t2026-10-06\t6477df3\n";
        let releases = parse_releases(text).expect("rows");
        assert_eq!(
            previous_release(&releases, None).map(|r| r.version.as_str()),
            Some("0.1.233")
        );
        assert_eq!(
            previous_release(&releases, Some("0.1.233")).map(|r| r.commit.as_str()),
            Some("6477df3")
        );
        assert!(previous_release(&releases, Some("0.1.86")).is_none());
        assert!(parse_releases("0.1.86\t2026-10-04\n").is_err());
        assert!(parse_releases("0.1.86\t2026-10-04\tC15C470\n").is_err());
    }

    #[test]
    fn the_draft_groups_commits_by_their_item_ids() {
        assert_eq!(group_of("M5.200 Show the CPU chart per core"), "Window");
        assert_eq!(group_of("19 numbered subject"), "Other");
        assert_eq!(group_of("HIST-ALIGN Share the edges"), "Window");
        assert_eq!(
            group_of("SOC-ALERT Alert on the SoC peak"),
            "Advice and analysis"
        );
        assert_eq!(group_of("M3b.16 Setup dialog"), "Installer and updates");
        assert_eq!(
            group_of("PROGRESS Record"),
            "Records and process (usually left out)"
        );
        let commits = vec![
            ("aaaaaaa".to_owned(), "UIR-38 Cache the charts".to_owned()),
            ("bbbbbbb".to_owned(), "PROGRESS Update".to_owned()),
        ];
        let draft = render_draft("0.1.234", "2026-10-12", "9c1c2b3", &commits);
        assert!(draft.starts_with("## 0.1.234 - 2026-10-12\n"));
        assert!(draft.contains("### Window (1)\n  aaaaaaa UIR-38 Cache the charts\n"));
        assert!(draft.contains("### Records and process (usually left out) (1)"));
        assert!(!draft.contains("### Security"));
    }

    #[test]
    fn utc_dates_follow_the_calendar() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_790_812_800), "2026-10-01");
        assert_eq!(utc_date(1_790_812_800 + 86_399), "2026-10-01");
        assert_eq!(utc_date(1_790_812_800 + 86_400 * 31), "2026-11-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
    }

    #[test]
    fn the_draft_arguments_need_the_flag_and_a_valid_version() {
        let a = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(parse_args(&a(&[])).is_err());
        assert!(parse_args(&a(&["--draft", "--version", "0.1"])).is_err());
        assert!(parse_args(&a(&["--draft", "--bogus"])).is_err());
        let o = parse_args(&a(&[
            "--draft",
            "--version",
            "0.1.234",
            "--since",
            "abc1234",
        ]))
        .expect("ok");
        assert_eq!(o.version.as_deref(), Some("0.1.234"));
        assert_eq!(o.since.as_deref(), Some("abc1234"));
    }
}
