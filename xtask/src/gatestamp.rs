//! The record of a passing gate, and the pre-commit check that a commit holds only content a passing gate checked
//! (item 235; BC-20 made mechanical).
//!
//! A passing `cargo xtask check` writes [`FILE`] in the checkout's git folder (`git rev-parse --absolute-git-dir`,
//! one per worktree): the `HEAD` it started from, and the git blob id of each path that differed from `HEAD` when
//! it started (or `deleted`). The pre-commit hook (`scripts/dev/git-hooks/pre-commit`, copied to `.git/hooks/`)
//! runs `cargo xtask gate-stamp --check`: the commit is refused unless `HEAD` is still the record's and every
//! staged change is in the record with the same content. An edit made while a gate runs, or after it, therefore
//! needs a new gate; a commit of part of the checked changes is accepted.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The record's file name in the git folder.
pub const FILE: &str = "perfy-gate-pass";

/// What a gate checked: the commit it started from and each changed path's blob id (`None`: deleted).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub head: String,
    pub entries: BTreeMap<String, Option<String>>,
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = crate::gaterun::output_within(
        crate::gitcmd::git(repo).args(args),
        crate::gaterun::SHORT_LIMIT,
    )
    .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The blob ids of `paths` as `git add` would store them (`git hash-object --stdin-paths`, with the checkout's
/// filters, so that a CRLF file hashes as its staged blob).
fn blob_ids(repo: &Path, paths: &[String]) -> Result<Vec<String>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut child = crate::gitcmd::git(repo)
        .args(["hash-object", "--stdin-paths"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git hash-object: {e}"))?;
    // Written on its own thread: git answers each path as it reads it, and a full output pipe must not block it.
    let mut stdin = child.stdin.take().ok_or("git hash-object: no stdin")?;
    let list: String = paths.iter().map(|p| format!("{p}\n")).collect();
    std::thread::spawn(move || {
        let _ = stdin.write_all(list.as_bytes());
    });
    let out = crate::gaterun::collect_within(child, crate::gaterun::SHORT_LIMIT)
        .map_err(|e| format!("git hash-object: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git hash-object failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let ids: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    if ids.len() != paths.len() {
        return Err("git hash-object returned a different number of ids".to_owned());
    }
    Ok(ids)
}

/// The record of the checkout's current state: `HEAD` and every changed path's content.
pub fn take(repo: &Path) -> Result<Stamp, String> {
    let head = git(repo, &["rev-parse", "HEAD"])?.trim().to_owned();
    let changed = crate::gatescope::changed_paths(repo)?;
    let (present, deleted): (Vec<String>, Vec<String>) =
        changed.into_iter().partition(|p| repo.join(p).is_file());
    let ids = blob_ids(repo, &present)?;
    let mut entries = BTreeMap::new();
    for (p, id) in present.into_iter().zip(ids) {
        entries.insert(p, Some(id));
    }
    for p in deleted {
        entries.insert(p, None);
    }
    Ok(Stamp { head, entries })
}

/// The record as text: `head <id>`, then `<blob id> <path>` or `deleted <path>`, one per line.
pub fn render(s: &Stamp) -> String {
    let mut out = format!("head {}\n", s.head);
    for (path, id) in &s.entries {
        match id {
            Some(id) => out.push_str(&format!("{id} {path}\n")),
            None => out.push_str(&format!("deleted {path}\n")),
        }
    }
    out
}

/// Parses [`render`]'s text.
pub fn parse(text: &str) -> Result<Stamp, String> {
    let mut lines = text.lines();
    let head = lines
        .next()
        .and_then(|l| l.strip_prefix("head "))
        .filter(|h| !h.is_empty())
        .ok_or("the gate record has no head line")?
        .to_owned();
    let mut entries = BTreeMap::new();
    for line in lines {
        let (id, path) = line
            .split_once(' ')
            .ok_or_else(|| format!("bad gate record line {line:?}"))?;
        entries.insert(path.to_owned(), (id != "deleted").then(|| id.to_owned()));
    }
    Ok(Stamp { head, entries })
}

/// The checkout's git folder (one per worktree).
pub fn git_dir(repo: &Path) -> Result<PathBuf, String> {
    Ok(PathBuf::from(
        git(repo, &["rev-parse", "--absolute-git-dir"])?.trim(),
    ))
}

/// The record's path in the checkout's git folder.
pub fn path(repo: &Path) -> Result<PathBuf, String> {
    Ok(git_dir(repo)?.join(FILE))
}

/// What differs between two records: `HEAD`, and each path whose content (or presence) differs, at most 12 named.
pub fn differences(before: &Stamp, after: &Stamp) -> Vec<String> {
    let mut out = Vec::new();
    if before.head != after.head {
        out.push(format!(
            "HEAD moved from {} to {}",
            short(&before.head),
            short(&after.head)
        ));
    }
    let paths: std::collections::BTreeSet<&String> =
        before.entries.keys().chain(after.entries.keys()).collect();
    let changed: Vec<&String> = paths
        .into_iter()
        .filter(|p| before.entries.get(*p) != after.entries.get(*p))
        .collect();
    for path in changed.iter().take(12) {
        out.push(format!("{path} changed"));
    }
    if changed.len() > 12 {
        out.push(format!("and {} more", changed.len() - 12));
    }
    out
}

/// R477-F1, R477-F11: `Ok` when `repo` still holds exactly what `record` holds (taken again now), else what
/// differs: a gate whose checked content changed while it ran does not record it.
pub fn still(repo: &Path, record: &Stamp) -> Result<(), String> {
    let now = take(repo)?;
    let found = differences(record, &now);
    if found.is_empty() {
        Ok(())
    } else {
        Err(found.join("; "))
    }
}

/// Writes `stamp` as the checkout's record.
pub fn write(repo: &Path, stamp: &Stamp) -> Result<(), String> {
    let file = path(repo)?;
    std::fs::write(&file, render(stamp)).map_err(|e| format!("{}: {e}", file.display()))
}

/// The staged changes against `HEAD`: each path with its staged blob id (`None`: deleted).
pub fn staged(repo: &Path) -> Result<Vec<(String, Option<String>)>, String> {
    let raw = git(
        repo,
        &[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-abbrev",
            "HEAD",
        ],
    )?;
    let mut out = Vec::new();
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    while let Some(meta) = fields.next() {
        let path = fields.next().ok_or("unexpected git diff --raw output")?;
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [_, _, _, new, status] = parts.as_slice() else {
            return Err("unexpected git diff --raw output".to_owned());
        };
        out.push((
            path.to_owned(),
            (!status.starts_with('D')).then(|| (*new).to_owned()),
        ));
    }
    Ok(out)
}

/// What keeps a commit of `staged` on `head` from being covered by `record` (nothing: covered).
pub fn uncovered(
    record: Option<&Stamp>,
    head: &str,
    staged: &[(String, Option<String>)],
) -> Vec<String> {
    let Some(record) = record else {
        return vec!["no passing gate is recorded for this checkout".to_owned()];
    };
    if record.head != head {
        return vec![format!(
            "the last passing gate started from {}, not from HEAD {}",
            short(&record.head),
            short(head)
        )];
    }
    staged
        .iter()
        .filter(|(path, id)| record.entries.get(path) != Some(id))
        .map(|(path, _)| {
            format!("{path}: not checked by the last passing gate (changed since, or not in it)")
        })
        .collect()
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// R477-F14: the paths the gate checked that a commit of `staged` leaves out. Such a commit is accepted (item 235),
/// but it was never built alone, so the hook names them.
pub fn left_out(record: &Stamp, staged: &[(String, Option<String>)]) -> Vec<String> {
    record
        .entries
        .keys()
        .filter(|path| !staged.iter().any(|(s, _)| s == *path))
        .cloned()
        .collect()
}

/// `cargo xtask gate-stamp --check` (the pre-commit hook): exits non-zero when the staged commit was not checked by
/// a passing gate.
pub fn run(args: &[String]) -> bool {
    if args != ["--check"] {
        eprintln!("gate-stamp: usage: gate-stamp --check");
        return false;
    }
    let repo = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("gate-stamp: {e}");
            return false;
        }
    };
    let problems = (|| -> Result<Vec<String>, String> {
        let head = git(&repo, &["rev-parse", "HEAD"])?.trim().to_owned();
        let record = match std::fs::read_to_string(path(&repo)?) {
            Ok(text) => Some(parse(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let staged = staged(&repo)?;
        let problems = uncovered(record.as_ref(), &head, &staged);
        if let Some(record) = record.as_ref().filter(|_| problems.is_empty()) {
            let left = left_out(record, &staged);
            if !left.is_empty() {
                eprintln!(
                    "gate-stamp: note: {} checked path(s) are not in this commit, which was not built without \
                     them:",
                    left.len()
                );
                for path in left.iter().take(12) {
                    eprintln!("  {path}");
                }
            }
        }
        Ok(problems)
    })();
    match problems {
        Ok(p) if p.is_empty() => true,
        Ok(p) => {
            eprintln!(
                "gate-stamp: this commit was not checked by a passing `cargo xtask check` (BC-20, item 235):"
            );
            for line in p.iter().take(20) {
                eprintln!("  {line}");
            }
            eprintln!("gate-stamp: run the gate on what you commit, then commit again");
            false
        }
        Err(e) => {
            eprintln!("gate-stamp: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(head: &str, entries: &[(&str, Option<&str>)]) -> Stamp {
        Stamp {
            head: head.to_owned(),
            entries: entries
                .iter()
                .map(|(p, id)| ((*p).to_owned(), id.map(str::to_owned)))
                .collect(),
        }
    }

    #[test]
    fn a_record_round_trips() {
        let s = stamp("abc123", &[("a.rs", Some("1111")), ("gone.md", None)]);
        assert_eq!(parse(&render(&s)), Ok(s));
        assert!(parse("").is_err());
        assert!(parse("head abc\nnospace\n").is_err());
    }

    /// Item 235: a commit is covered only by a passing gate of the same HEAD whose record holds each staged
    /// change with the same content; part of the checked changes is accepted.
    #[test]
    fn only_checked_content_is_committed() {
        let record = stamp(
            "h1",
            &[
                ("a.rs", Some("aa")),
                ("b.rs", Some("bb")),
                ("gone.md", None),
            ],
        );
        let staged = |items: &[(&str, Option<&str>)]| -> Vec<(String, Option<String>)> {
            items
                .iter()
                .map(|(p, id)| ((*p).to_owned(), id.map(str::to_owned)))
                .collect()
        };
        assert!(uncovered(Some(&record), "h1", &staged(&[("a.rs", Some("aa"))])).is_empty());
        assert!(
            uncovered(
                Some(&record),
                "h1",
                &staged(&[("gone.md", None), ("b.rs", Some("bb"))])
            )
            .is_empty()
        );
        assert_eq!(
            uncovered(Some(&record), "h1", &staged(&[("a.rs", Some("a2"))])).len(),
            1,
            "edited after the gate"
        );
        assert_eq!(
            uncovered(Some(&record), "h1", &staged(&[("c.rs", Some("cc"))])).len(),
            1
        );
        assert_eq!(
            uncovered(Some(&record), "h2", &staged(&[("a.rs", Some("aa"))])).len(),
            1
        );
        assert_eq!(uncovered(None, "h1", &[]).len(), 1);
        assert_eq!(
            left_out(&record, &staged(&[("a.rs", Some("aa"))])),
            ["b.rs", "gone.md"]
        );
        assert!(
            left_out(
                &record,
                &staged(&[
                    ("a.rs", Some("aa")),
                    ("b.rs", Some("bb")),
                    ("gone.md", None)
                ])
            )
            .is_empty()
        );
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let ok = crate::gitcmd::git(dir)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok, "git {args:?}");
    }

    /// The record taken from a checkout covers a staging of the same content, and not one edited afterwards.
    #[test]
    fn a_taken_record_covers_the_same_staged_content() {
        let dir = std::env::temp_dir().join(format!("perfy-gatestamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create");
        git_ok(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), b"one\r\n").expect("write");
        std::fs::write(dir.join("gone.txt"), b"x").expect("write");
        git_ok(&dir, &["add", "a.txt", "gone.txt"]);
        git_ok(
            &dir,
            &[
                "-c",
                "user.name=Stamp Test",
                "-c",
                "user.email=stamp-test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "one",
            ],
        );
        std::fs::write(dir.join("a.txt"), b"two\r\n").expect("edit");
        std::fs::write(dir.join("new.txt"), b"new").expect("write");
        std::fs::remove_file(dir.join("gone.txt")).expect("delete");
        let record = take(&dir).expect("record");
        let head = git(&dir, &["rev-parse", "HEAD"])
            .expect("head")
            .trim()
            .to_owned();
        git_ok(&dir, &["add", "-A"]);
        assert!(uncovered(Some(&record), &head, &staged(&dir).expect("staged")).is_empty());
        std::fs::write(dir.join("a.txt"), b"three\r\n").expect("edit again");
        git_ok(&dir, &["add", "a.txt"]);
        let left = uncovered(Some(&record), &head, &staged(&dir).expect("staged"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left[0].starts_with("a.txt:"), "{left:?}");
    }

    /// R477-F11: a record taken again is compared with the one a gate took at its start: an edit, a new file or
    /// a deleted one made meanwhile is named; an edit reverted before the comparison is not seen.
    #[test]
    fn an_edit_made_since_the_record_is_named() {
        let dir = crate::scratch::Scratch::at("gatestamp", "still");
        std::fs::create_dir_all(&*dir).expect("create");
        git_ok(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), b"one\n").expect("write");
        git_ok(&dir, &["add", "a.txt"]);
        git_ok(
            &dir,
            &[
                "-c",
                "user.name=Stamp Test",
                "-c",
                "user.email=stamp-test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "one",
            ],
        );
        std::fs::write(dir.join("a.txt"), b"two\n").expect("edit");
        let record = take(&dir).expect("record");
        assert_eq!(still(&dir, &record), Ok(()));
        std::fs::write(dir.join("a.txt"), b"three\n").expect("edit again");
        std::fs::write(dir.join("new.txt"), b"new\n").expect("a new file");
        let changed = still(&dir, &record);
        std::fs::write(dir.join("a.txt"), b"two\n").expect("revert");
        std::fs::remove_file(dir.join("new.txt")).expect("remove");
        assert_eq!(
            changed,
            Err("a.txt changed; new.txt changed".to_owned()),
            "{changed:?}"
        );
        assert_eq!(still(&dir, &record), Ok(()));
    }
}
