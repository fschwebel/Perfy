//! `cargo xtask snapshot` (DEC-156, docs/dev/publishing.md): one commit per publication on the branch
//! `github-snapshot`, whose history is what the GitHub remote holds. The new commit has the tree of the commit
//! being published (`HEAD`, or `--commit <rev>`) and the previous snapshot commit as its only parent, so that the
//! public history gains one commit per publication and is force-pushed only when that history itself must change
//! (publishing.md section 1). Its author and committer are copied
//! from the previous snapshot commit, whose e-mails must be GitHub noreply addresses (never written into the
//! repository, never printed); its message is `Perfy <version> (<UTC date>)` and one paragraph.
//!
//! The command needs a clean working tree and scans the published tree with the leak check and the licence scan
//! before it writes anything. It creates the commit with `git commit-tree`, the identity in the `GIT_AUTHOR_*` and
//! `GIT_COMMITTER_*` variables of that child process only, moves the branch with `git update-ref <ref> <new> <old>`
//! (refused if the branch moved meanwhile) and prints the push command. It never pushes and never contacts the
//! network: the user pushes. `--dry-run` says what it would do and changes nothing.
//!
//! `snapshot --replay` publishes main's commits one by one instead (`crate::replay`, publishing.md section 5).

use crate::index::IndexFile;
use crate::leak::Identifier;
use std::path::Path;

/// The branch that holds one commit per publication.
pub const BRANCH: &str = "refs/heads/github-snapshot";

/// The command that publishes the branch; the user runs it.
pub const PUSH: &str = "git push github github-snapshot:main";

/// The `git log` format of the identity of a commit: author name, author e-mail, committer name, committer e-mail,
/// separated by NUL characters.
const IDENTITY_FORMAT: &str = "--format=%an%x00%ae%x00%cn%x00%ce";

/// The end of a GitHub noreply address. Commits prepared for GitHub use one (conventions.md section 1), and the new
/// snapshot copies the previous snapshot's e-mails into the public history, so both must be one.
const NOREPLY: &str = "@users.noreply.github.com";

/// The review step printed after a publication: `--format=fuller` also shows the committer, which the default format
/// of `git show` leaves out.
const REVIEW: &str = "git show --stat --format=fuller github-snapshot";

/// The options of the command.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    /// The commit whose tree is published (`HEAD` by default).
    pub commit: String,
    /// The version named in the message; `None` reads the newest released entry of the tree's `CHANGELOG.md`.
    pub version: Option<String>,
    /// Say what would be done and change nothing.
    pub dry_run: bool,
}

/// Parses `snapshot [--commit <rev>] [--version <x.y.z>] [--dry-run]`.
pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut commit: Option<String> = None;
    let mut version: Option<String> = None;
    let mut dry_run = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--commit" => {
                let value = it.next().ok_or("--commit needs a revision")?;
                if value.is_empty() || value.starts_with('-') {
                    return Err(format!("--commit {value:?} is not a revision"));
                }
                if commit.replace(value.clone()).is_some() {
                    return Err("--commit is given twice".to_owned());
                }
            }
            "--version" => {
                let value = it.next().ok_or("--version needs a version x.y.z")?;
                if !crate::msi::valid_version(value) {
                    return Err(format!("--version {value:?} is not a version x.y.z"));
                }
                if version.replace(value.clone()).is_some() {
                    return Err("--version is given twice".to_owned());
                }
            }
            "--dry-run" => {
                if dry_run {
                    return Err("--dry-run is given twice".to_owned());
                }
                dry_run = true;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(Options {
        commit: commit.unwrap_or_else(|| "HEAD".to_owned()),
        version,
        dry_run,
    })
}

/// The subject line of a snapshot commit.
pub fn subject(version: &str, utc_date: &str) -> String {
    format!("Perfy {version} ({utc_date})")
}

/// The paragraph under the subject.
pub fn paragraph(version: &str) -> String {
    format!(
        "The source tree of release {version}, published as one commit on top of the previous snapshot; the \
         development history is kept privately. See README.md, CHANGELOG.md and docs/."
    )
}

/// The newest released version of a `CHANGELOG.md` text (the first entry that is not `Unreleased`).
pub fn newest_release(changelog: &str) -> Result<String, String> {
    let entries = crate::changelog::parse(changelog).map_err(|problems| {
        format!(
            "CHANGELOG.md of the published tree does not parse ({}); pass --version",
            problems.join("; ")
        )
    })?;
    entries.into_iter().find_map(|e| e.version).ok_or_else(|| {
        "CHANGELOG.md of the published tree has no released entry; pass --version".to_owned()
    })
}

/// The author and committer of the previous snapshot commit. Never printed: `Debug` shows no value, and error
/// messages name the field, never its content.
pub struct Identity {
    author_name: String,
    author_email: String,
    committer_name: String,
    committer_email: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Identity(not shown)")
    }
}

impl Identity {
    /// The four values, for redaction.
    fn values(&self) -> [&str; 4] {
        [
            &self.author_name,
            &self.author_email,
            &self.committer_name,
            &self.committer_email,
        ]
    }

    /// `text` with every value of the identity replaced by `<identity>`.
    pub fn redact(&self, text: &str) -> String {
        self.values()
            .iter()
            .fold(text.to_owned(), |t, v| t.replace(v, "<identity>"))
    }

    /// Sets the identity as the author and committer of the `git` child process `cmd` (its `GIT_AUTHOR_*` and
    /// `GIT_COMMITTER_*` variables), not of this process.
    pub fn set_env(&self, cmd: &mut std::process::Command) {
        cmd.env("GIT_AUTHOR_NAME", &self.author_name)
            .env("GIT_AUTHOR_EMAIL", &self.author_email)
            .env("GIT_COMMITTER_NAME", &self.committer_name)
            .env("GIT_COMMITTER_EMAIL", &self.committer_email);
    }
}

/// Whether `email` is a GitHub noreply address: a local part, then [`NOREPLY`] in any case.
fn is_noreply(email: &str) -> bool {
    email.len() > NOREPLY.len()
        && email
            .get(email.len() - NOREPLY.len()..)
            .is_some_and(|end| end.eq_ignore_ascii_case(NOREPLY))
}

/// Parses the output of `git log -1` with [`IDENTITY_FORMAT`]: four non-empty one-line fields, whose e-mails are
/// GitHub noreply addresses.
pub fn parse_identity(output: &[u8]) -> Result<Identity, String> {
    const FIELDS: [&str; 4] = [
        "author name",
        "author e-mail",
        "committer name",
        "committer e-mail",
    ];
    let text = std::str::from_utf8(output)
        .map_err(|_| "the previous snapshot's identity is not UTF-8".to_owned())?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let fields: Vec<&str> = text.split('\0').collect();
    let [an, ae, cn, ce] = fields.as_slice() else {
        return Err(format!(
            "the previous snapshot's identity has {} fields instead of 4",
            fields.len()
        ));
    };
    for (name, value) in FIELDS.iter().zip([an, ae, cn, ce]) {
        if value.trim().is_empty() || value.contains(['\n', '\r', '<', '>']) {
            return Err(format!(
                "the previous snapshot's {name} is empty or not one line"
            ));
        }
    }
    for (name, email) in [("author e-mail", ae), ("committer e-mail", ce)] {
        if !is_noreply(email) {
            return Err(format!(
                "the previous snapshot's {name} is not a GitHub noreply address (one that ends in {NOREPLY}), and the \
                 new snapshot would copy it into the public history: check github-snapshot, which an amend or a move \
                 of the branch changes (docs/dev/publishing.md section 1)"
            ));
        }
    }
    Ok(Identity {
        author_name: (*an).to_owned(),
        author_email: (*ae).to_owned(),
        committer_name: (*cn).to_owned(),
        committer_email: (*ce).to_owned(),
    })
}

/// What a snapshot publishes.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// The published commit (full id).
    pub commit: String,
    /// Its tree.
    pub tree: String,
    /// The previous snapshot commit, the only parent of the new one.
    pub previous: String,
    pub version: String,
    pub subject: String,
    pub paragraph: String,
}

/// What the command did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `--dry-run`: nothing changed.
    DryRun(Plan),
    /// The new snapshot commit, now at the tip of [`BRANCH`].
    Published { plan: Plan, new: String },
}

/// Standard output of a successful `git <args>`, as text without the final newline.
pub fn git_text(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = crate::gitcmd::git(repo)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
}

/// The object id `spec` names, `None` if it names none (`git rev-parse --verify --quiet`).
pub fn resolve(repo: &Path, spec: &str) -> Result<Option<String>, String> {
    let out = crate::gitcmd::git(repo)
        .args(["rev-parse", "--verify", "--quiet", spec])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && is_object_id(&id)).then_some(id))
}

/// Whether `id` is a full SHA-1 or SHA-256 object id in lower-case hexadecimal.
pub fn is_object_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The first 12 digits of an object id, for messages.
pub fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

/// Refuses unless the working tree of `repo` is clean: no change and no untracked file, so that the `xtask` that
/// runs (built from the working tree) applies the rules of `HEAD`.
pub fn require_clean(repo: &Path) -> Result<(), String> {
    let status = git_text(repo, &["status", "--porcelain=v1", "--untracked-files=all"])?;
    if status.is_empty() {
        Ok(())
    } else {
        Err(
            "the working tree is not clean (git status lists changes or untracked files); commit or remove them first"
                .to_owned(),
        )
    }
}

/// The author and committer of the snapshot commit `commit`, which must be GitHub noreply addresses
/// ([`parse_identity`]).
pub fn read_identity(repo: &Path, commit: &str) -> Result<Identity, String> {
    let out = crate::gitcmd::git(repo)
        .args(["log", "-1", "--no-show-signature", IDENTITY_FORMAT, commit])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err("git log cannot read the previous snapshot's identity".to_owned());
    }
    parse_identity(&out.stdout)
}

/// Prepares and, unless `o.dry_run`, makes the snapshot of `repo`: the tree of `o.commit` on top of [`BRANCH`],
/// dated `utc_date`, after `check` found no problem in the tree's files.
pub fn run_in(
    repo: &Path,
    o: &Options,
    utc_date: &str,
    check: impl Fn(&[IndexFile]) -> Vec<String>,
) -> Result<Outcome, String> {
    require_clean(repo)?;
    let commit = resolve(repo, &format!("{}^{{commit}}", o.commit))?
        .ok_or_else(|| format!("{:?} is not a commit", o.commit))?;
    let tree = resolve(repo, &format!("{commit}^{{tree}}"))?
        .ok_or_else(|| format!("the tree of {} cannot be read", short(&commit)))?;
    let previous = resolve(repo, &format!("{BRANCH}^{{commit}}"))?.ok_or_else(|| {
        format!(
            "{BRANCH} does not exist: the first publication is made by hand (docs/dev/publishing.md section 4)"
        )
    })?;
    let previous_tree = resolve(repo, &format!("{previous}^{{tree}}"))?
        .ok_or("the tree of the previous snapshot cannot be read")?;
    if previous_tree == tree {
        return Err(format!(
            "the previous snapshot {} already has the tree of {}: nothing to publish",
            short(&previous),
            short(&commit)
        ));
    }
    let files = crate::index::tree_files(repo, &tree)?;
    let problems = check(&files);
    if !problems.is_empty() {
        return Err(format!(
            "the tree of {} does not pass the checks:\n  {}",
            short(&commit),
            problems.join("\n  ")
        ));
    }
    let version = match &o.version {
        Some(v) => v.clone(),
        None => {
            let changelog = files
                .iter()
                .find(|f| f.path == crate::changelog::FILE)
                .ok_or("the published tree has no CHANGELOG.md; pass --version")?;
            newest_release(&String::from_utf8_lossy(&changelog.content))?
        }
    };
    let identity = read_identity(repo, &previous)?;
    let plan = Plan {
        subject: subject(&version, utc_date),
        paragraph: paragraph(&version),
        commit,
        tree,
        previous,
        version,
    };
    if o.dry_run {
        return Ok(Outcome::DryRun(plan));
    }
    let mut commit_tree = crate::gitcmd::git(repo);
    commit_tree.args([
        "commit-tree",
        &plan.tree,
        "-p",
        &plan.previous,
        "-m",
        &plan.subject,
        "-m",
        &plan.paragraph,
    ]);
    identity.set_env(&mut commit_tree);
    let made = commit_tree
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !made.status.success() {
        return Err(format!(
            "git commit-tree failed: {}",
            identity.redact(String::from_utf8_lossy(&made.stderr).trim())
        ));
    }
    let new = String::from_utf8_lossy(&made.stdout).trim().to_owned();
    if !is_object_id(&new) {
        return Err("git commit-tree printed no commit id".to_owned());
    }
    let moved = crate::gitcmd::git(repo)
        .args([
            "update-ref",
            "-m",
            &format!("snapshot: {}", plan.subject),
            BRANCH,
            &new,
            &plan.previous,
        ])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !moved.status.success() {
        return Err(format!(
            "{BRANCH} moved meanwhile or cannot be updated, so it was left as it is (the new commit {} is not \
             referenced): {}",
            short(&new),
            identity.redact(String::from_utf8_lossy(&moved.stderr).trim())
        ));
    }
    Ok(Outcome::Published { plan, new })
}

/// The checks of a publication over the files of the published tree: the leak check with the identifiers `ids`
/// and the licence scan.
pub fn tree_problems(files: &[IndexFile], ids: &[Identifier]) -> Vec<String> {
    let mut out = crate::leak::files_problems(files, ids);
    out.extend(crate::licence::problems_in(files));
    out
}

/// The lines the command prints for `outcome`.
fn report(outcome: &Outcome) -> Vec<String> {
    match outcome {
        Outcome::DryRun(plan) => vec![
            format!(
                "dry run, nothing changed: would commit the tree {} of {} as \"{}\" on top of github-snapshot {}, \
                 with the author and committer of that commit",
                short(&plan.tree),
                short(&plan.commit),
                plan.subject,
                short(&plan.previous)
            ),
            format!("the push would then be: {PUSH}"),
        ],
        Outcome::Published { plan, new } => vec![
            format!(
                "github-snapshot moved from {} to {}: \"{}\", the tree of {}",
                short(&plan.previous),
                short(new),
                plan.subject,
                short(&plan.commit)
            ),
            format!("review it ({REVIEW}), then the user pushes it: {PUSH}"),
        ],
    }
}

/// The command on `repo` with `args`, dated `utc_date`: the lines it prints, or why it refused. The published tree
/// is checked by [`tree_problems`] with the identifiers `ids` returns (this machine's and the private terms in
/// [`run`]), read only once the refusals that need no identifier have passed.
fn command(
    repo: &Path,
    args: &[String],
    utc_date: &str,
    ids: impl Fn() -> Result<Vec<Identifier>, String>,
) -> Result<Vec<String>, String> {
    let o = parse_args(args)?;
    let check = |files: &[IndexFile]| match ids() {
        Ok(ids) => tree_problems(files, &ids),
        Err(e) => vec![e],
    };
    run_in(repo, &o, utc_date, check).map(|outcome| report(&outcome))
}

/// Today's date in UTC, `yyyy-mm-dd`.
fn today() -> Result<String, String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "the system clock is before 1970".to_owned())?
        .as_secs();
    Ok(crate::changelog::utc_date(secs))
}

pub fn run(args: &[String]) -> bool {
    if crate::replay::requested(args) {
        return crate::replay::run(args);
    }
    let result = today().and_then(|date| {
        command(
            &crate::repo_root(),
            args,
            &date,
            crate::leak::read_identifiers_and_terms,
        )
    });
    match result {
        Ok(lines) => {
            for line in lines {
                println!("snapshot: {line}");
            }
            true
        }
        Err(e) => {
            eprintln!("snapshot: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn the_defaults_publish_head_with_the_changelog_version() {
        assert_eq!(
            parse_args(&[]),
            Ok(Options {
                commit: "HEAD".to_owned(),
                version: None,
                dry_run: false
            })
        );
        assert_eq!(
            parse_args(&strings(&[
                "--dry-run",
                "--commit",
                "abc123",
                "--version",
                "0.1.448"
            ])),
            Ok(Options {
                commit: "abc123".to_owned(),
                version: Some("0.1.448".to_owned()),
                dry_run: true
            })
        );
    }

    #[test]
    fn wrong_arguments_are_refused() {
        for args in [
            &["--commit"][..],
            &["--commit", "-x"],
            &["--commit", ""],
            &["--commit", "a", "--commit", "b"],
            &["--version"],
            &["--version", "1.2"],
            &["--version", "0.1.448 (x)"],
            &["--version", "0.1.1", "--version", "0.1.2"],
            &["--dry-run", "--dry-run"],
            &["--push"],
            &["HEAD"],
        ] {
            assert!(parse_args(&strings(args)).is_err(), "{args:?}");
        }
    }

    #[test]
    fn the_message_names_the_version_and_the_utc_date() {
        assert_eq!(
            subject("0.1.448", "2026-10-31"),
            "Perfy 0.1.448 (2026-10-31)"
        );
        let p = paragraph("0.1.448");
        assert!(
            p.starts_with("The source tree of release 0.1.448, published as one commit"),
            "{p}"
        );
        assert!(!p.contains('\n'), "one paragraph on one line");
    }

    #[test]
    fn the_default_version_is_the_newest_released_entry() {
        let text = "# Changelog\n\nIntro.\n\n## Unreleased\n\n- Nothing yet.\n\n## 0.2.0 - 2026-10-20\n\n- One.\n\n\
                    ## 0.1.0 - 2026-10-01\n\n- Two.\n";
        assert_eq!(newest_release(text), Ok("0.2.0".to_owned()));
        let unreleased = "# Changelog\n\n## Unreleased\n\n- Nothing yet.\n";
        assert!(newest_release(unreleased).is_err());
        assert!(newest_release("not a changelog\n").is_err());
    }

    #[test]
    fn the_identity_has_four_one_line_fields_and_is_never_shown() {
        let id = parse_identity(
            b"An Author\0author@users.noreply.github.com\0A Committer\0committer@users.noreply.github.com\n",
        )
        .expect("parses");
        assert_eq!(
            id.values(),
            [
                "An Author",
                "author@users.noreply.github.com",
                "A Committer",
                "committer@users.noreply.github.com"
            ]
        );
        let shown = format!("{id:?}");
        assert!(id.values().iter().all(|v| !shown.contains(v)), "{shown}");
        assert_eq!(
            id.redact("error: An Author <author@users.noreply.github.com>"),
            "error: <identity> <<identity>>"
        );
        // Refused, and the message names the field, never its value (all values here contain "ZZ").
        for bad in [
            &b"ZZan\0ZZae\0ZZcn\n"[..],
            b"ZZan\0ZZae\0ZZcn\0ZZce\0ZZextra\n",
            b"\0ZZae\0ZZcn\0ZZce\n",
            b"ZZan\0ZZae\0 \0ZZce\n",
            b"ZZan\0ZZae\nZZx\0ZZcn\0ZZce\n",
            b"ZZan\0<ZZae>\0ZZcn\0ZZce\n",
            b"ZZan\0\xff\0ZZcn\0ZZce\n",
            b"ZZan\0ZZae@example.invalid\0ZZcn\0ZZce@users.noreply.github.com\n",
            b"ZZan\0ZZae@users.noreply.github.com\0ZZcn\0ZZce@example.invalid\n",
        ] {
            let err = parse_identity(bad).expect_err("refused");
            assert!(!err.contains("ZZ"), "{err}");
        }
    }

    /// N4-LIC-03: the snapshot copies the previous snapshot's e-mails into the public history, so each must be a
    /// GitHub noreply address: a local part, then the noreply domain, in any case; anything else is refused, the
    /// field named, and a cut inside a multi-byte character is a refusal, not a panic.
    #[test]
    fn the_identity_must_be_github_noreply_addresses() {
        for good in [
            "0+someone@users.noreply.github.com",
            "someone@USERS.NOREPLY.GITHUB.COM",
            "\u{e9}@users.noreply.github.com",
        ] {
            assert!(is_noreply(good), "{good}");
        }
        for bad in [
            "",
            "@users.noreply.github.com",
            "someone@example.invalid",
            "someone@xusers.noreply.github.com",
            "someone@users.noreply.github.com.example",
            "ab\u{e9}users.noreply.github.com",
        ] {
            assert!(!is_noreply(bad), "{bad}");
        }
        let committer =
            parse_identity(b"ZZan\0ZZae@users.noreply.github.com\0ZZcn\0ZZce@example.invalid\n")
                .expect_err("refused");
        assert!(
            committer.starts_with(
                "the previous snapshot's committer e-mail is not a GitHub noreply address"
            ),
            "{committer}"
        );
        let author =
            parse_identity(b"ZZan\0ZZae@example.invalid\0ZZcn\0ZZce@users.noreply.github.com\n")
                .expect_err("refused");
        assert!(
            author.starts_with(
                "the previous snapshot's author e-mail is not a GitHub noreply address"
            ),
            "{author}"
        );
    }

    // A temporary repository with a first snapshot (no parent, its own identity) and later commits on main.

    fn git_available() -> bool {
        crate::progpath::command("git.exe")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::gitcmd::git(dir)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    const CHANGELOG: &str = "# Changelog\n\nIntro.\n\n## Unreleased\n\n- Nothing yet.\n\n## 0.2.0 - 2026-10-20\n\n- One.\n";

    /// The snapshot identity of the fixture: four distinct values, none of them the repository's own, with noreply
    /// e-mails of the GitHub user id 0, which no account has.
    const SNAPSHOT_ID: [(&str, &str); 4] = [
        ("GIT_AUTHOR_NAME", "Snapshot Author"),
        (
            "GIT_AUTHOR_EMAIL",
            "0+snapshot-author@users.noreply.github.com",
        ),
        ("GIT_COMMITTER_NAME", "Snapshot Committer"),
        (
            "GIT_COMMITTER_EMAIL",
            "0+snapshot-committer@users.noreply.github.com",
        ),
    ];

    /// A repository in its own temporary folder: main has three commits (a.txt "1", "2", "3"); the first
    /// snapshot is the first commit's tree as one commit with no parent, by [`SNAPSHOT_ID`]. `None` without git.
    fn fixture(name: &str) -> Option<PathBuf> {
        if !git_available() {
            eprintln!("git is not on PATH: the snapshot test against a repository is skipped");
            return None;
        }
        let dir =
            std::env::temp_dir().join(format!("perfy-snapshot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create");
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.name", "Main Author"]);
        git(&dir, &["config", "user.email", "main@example.invalid"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        std::fs::write(dir.join("CHANGELOG.md"), CHANGELOG).expect("write");
        for n in ["1", "2", "3"] {
            std::fs::write(dir.join("a.txt"), n).expect("write");
            git(&dir, &["add", "CHANGELOG.md", "a.txt"]);
            git(&dir, &["commit", "-q", "-m", n]);
        }
        let first_tree = git(&dir, &["rev-parse", "HEAD~2^{tree}"]);
        let mut cmd = crate::gitcmd::git(&dir);
        cmd.args(["commit-tree", &first_tree, "-m", "Perfy (2026-10-19)"]);
        for (k, v) in SNAPSHOT_ID {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("git runs");
        assert!(out.status.success());
        let first = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        git(&dir, &["update-ref", BRANCH, &first]);
        Some(dir)
    }

    fn options(commit: &str, dry_run: bool) -> Options {
        Options {
            commit: commit.to_owned(),
            version: None,
            dry_run,
        }
    }

    fn no_problem(_: &[IndexFile]) -> Vec<String> {
        Vec::new()
    }

    /// The new commit has the published tree, the previous snapshot as its only parent, the previous snapshot's
    /// author and committer (not the repository's identity) and the message of DEC-156; the branch moved to it.
    #[test]
    fn a_snapshot_is_one_commit_on_the_previous_one_with_its_identity() {
        let Some(dir) = fixture("publish") else {
            return;
        };
        let before = git(&dir, &["rev-parse", BRANCH]);
        let outcome =
            run_in(&dir, &options("HEAD", false), "2026-10-31", no_problem).expect("published");
        let Outcome::Published { plan, new } = outcome else {
            panic!("not published: {outcome:?}");
        };
        assert_eq!(git(&dir, &["rev-parse", BRANCH]), new);
        assert_eq!(
            git(&dir, &["rev-list", "--parents", "-n", "1", &new]),
            format!("{new} {before}")
        );
        assert_eq!(
            git(&dir, &["rev-parse", &format!("{new}^{{tree}}")]),
            git(&dir, &["rev-parse", "HEAD^{tree}"])
        );
        assert_eq!(plan.version, "0.2.0");
        assert_eq!(
            git(&dir, &["log", "-1", "--format=%an|%ae|%cn|%ce", &new]),
            "Snapshot Author|0+snapshot-author@users.noreply.github.com|Snapshot Committer|\
             0+snapshot-committer@users.noreply.github.com"
        );
        assert_eq!(
            git(&dir, &["log", "-1", "--format=%s", &new]),
            "Perfy 0.2.0 (2026-10-31)"
        );
        assert_eq!(
            git(&dir, &["log", "-1", "--format=%b", &new]),
            paragraph("0.2.0")
        );
        // --commit publishes that commit's tree, and --version names the version.
        let again = Options {
            commit: "HEAD~1".to_owned(),
            version: Some("0.3.0".to_owned()),
            dry_run: false,
        };
        let Ok(Outcome::Published { new: second, .. }) =
            run_in(&dir, &again, "2026-11-01", no_problem)
        else {
            panic!("the second publication failed");
        };
        assert_eq!(
            git(&dir, &["rev-list", "--parents", "-n", "1", &second]),
            format!("{second} {new}")
        );
        assert_eq!(
            git(&dir, &["rev-parse", &format!("{second}^{{tree}}")]),
            git(&dir, &["rev-parse", "HEAD~1^{tree}"])
        );
        assert_eq!(
            git(&dir, &["log", "-1", "--format=%s", &second]),
            "Perfy 0.3.0 (2026-11-01)"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A dry run says what it would publish and moves nothing.
    #[test]
    fn a_dry_run_changes_nothing() {
        let Some(dir) = fixture("dry") else { return };
        let before = git(&dir, &["rev-parse", BRANCH]);
        let outcome =
            run_in(&dir, &options("HEAD", true), "2026-10-31", no_problem).expect("planned");
        let Outcome::DryRun(plan) = outcome else {
            panic!("not a dry run: {outcome:?}");
        };
        assert_eq!(plan.previous, before);
        assert_eq!(plan.tree, git(&dir, &["rev-parse", "HEAD^{tree}"]));
        assert_eq!(plan.subject, "Perfy 0.2.0 (2026-10-31)");
        assert_eq!(git(&dir, &["rev-parse", BRANCH]), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Nothing is written when the working tree is not clean, when the tree fails a check, when it is the
    /// previous snapshot's tree, or when there is no previous snapshot.
    #[test]
    fn a_snapshot_is_refused_before_anything_is_written() {
        let Some(dir) = fixture("refused") else {
            return;
        };
        let before = git(&dir, &["rev-parse", BRANCH]);
        std::fs::write(dir.join("stray.txt"), "x").expect("write");
        let dirty = run_in(&dir, &options("HEAD", false), "2026-10-31", no_problem);
        assert!(
            dirty.as_ref().is_err_and(|e| e.contains("not clean")),
            "{dirty:?}"
        );
        std::fs::remove_file(dir.join("stray.txt")).expect("remove");
        let failing = run_in(
            &dir,
            &options("HEAD", false),
            "2026-10-31",
            |_: &[IndexFile]| vec!["a.txt contains: user name".to_owned()],
        );
        assert!(
            failing
                .as_ref()
                .is_err_and(|e| e.contains("does not pass the checks")),
            "{failing:?}"
        );
        let same = run_in(&dir, &options("HEAD~2", false), "2026-10-31", no_problem);
        assert!(
            same.as_ref()
                .is_err_and(|e| e.contains("nothing to publish")),
            "{same:?}"
        );
        assert_eq!(
            git(&dir, &["rev-parse", BRANCH]),
            before,
            "the branch did not move"
        );
        git(&dir, &["update-ref", "-d", BRANCH]);
        let first = run_in(&dir, &options("HEAD", false), "2026-10-31", no_problem);
        assert!(
            first.as_ref().is_err_and(|e| e.contains("does not exist")),
            "{first:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Two synthetic identifiers, never this machine's: the command's tests pass them instead of the query.
    fn synthetic_ids() -> Result<Vec<Identifier>, String> {
        Ok(vec![
            Identifier {
                category: "user name".to_owned(),
                value: "AlicePerfy".to_owned(),
            },
            Identifier {
                category: "computer name".to_owned(),
                value: "QZ7K".to_owned(),
            },
        ])
    }

    /// N4-LIC-01: the command checks the published tree with the leak check and the licence scan themselves, not
    /// a stand-in: a committed file that holds the identifiers and a stray executable are refused, named by path
    /// and category, never by value, and the branch does not move. A failing identifier query refuses, and so does
    /// one that returns no identifier.
    #[test]
    fn the_command_checks_the_published_tree_with_the_leak_check_and_the_licence_scan() {
        let Some(dir) = fixture("checks") else {
            return;
        };
        std::fs::write(dir.join("notes.txt"), "built by aliceperfy on QZ7K").expect("write");
        std::fs::write(dir.join("x.dll"), b"MZ\x90\x00").expect("write");
        std::fs::write(dir.join("clean.txt"), "nothing to see").expect("write");
        git(&dir, &["add", "notes.txt", "x.dll", "clean.txt"]);
        git(&dir, &["commit", "-q", "-m", "4"]);
        let before = git(&dir, &["rev-parse", BRANCH]);
        let err = command(&dir, &[], "2026-11-01", synthetic_ids).expect_err("refused");
        let lines: Vec<&str> = err.lines().map(str::trim).collect();
        assert!(
            lines.contains(&"notes.txt contains: user name, computer name"),
            "{err}"
        );
        assert!(
            lines.contains(&"x.dll: binary file is not on the allow-list"),
            "{err}"
        );
        assert!(!err.contains("clean.txt"), "{err}");
        let lower = err.to_ascii_lowercase();
        assert!(
            !lower.contains("aliceperfy") && !lower.contains("qz7k"),
            "{err}"
        );
        assert_eq!(git(&dir, &["rev-parse", BRANCH]), before);
        let failed = command(&dir, &[], "2026-11-01", || {
            Err("the identifier query failed".to_owned())
        });
        assert!(
            failed
                .as_ref()
                .is_err_and(|e| e.contains("the identifier query failed")),
            "{failed:?}"
        );
        let none = command(&dir, &[], "2026-11-01", || Ok(Vec::new()));
        assert!(
            none.as_ref()
                .is_err_and(|e| e.contains("no machine identifier to check")),
            "{none:?}"
        );
        assert_eq!(git(&dir, &["rev-parse", BRANCH]), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// N4-LIC-02: when github-snapshot moves between its read and its update (here from inside the check, which
    /// runs after the read), the update is refused and the branch keeps the commit it was moved to.
    #[test]
    fn a_branch_moved_meanwhile_is_not_overwritten() {
        let Some(dir) = fixture("moved") else {
            return;
        };
        let elsewhere = git(&dir, &["rev-parse", "HEAD~1"]);
        let move_the_branch = |_: &[IndexFile]| {
            git(&dir, &["update-ref", BRANCH, &elsewhere]);
            Vec::new()
        };
        let outcome = run_in(&dir, &options("HEAD", false), "2026-11-01", move_the_branch);
        assert!(
            outcome
                .as_ref()
                .is_err_and(|e| e.contains("moved meanwhile")),
            "{outcome:?}"
        );
        assert_eq!(git(&dir, &["rev-parse", BRANCH]), elsewhere);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn plan() -> Plan {
        Plan {
            commit: "1".repeat(40),
            tree: "2".repeat(40),
            previous: "3".repeat(40),
            version: "0.2.0".to_owned(),
            subject: subject("0.2.0", "2026-11-01"),
            paragraph: paragraph("0.2.0"),
        }
    }

    /// What the command prints: a dry run says that nothing changed, a publication names the review step, and both
    /// name the push that the user runs.
    #[test]
    fn the_report_says_what_changed_and_names_the_push() {
        let dry = report(&Outcome::DryRun(plan()));
        assert_eq!(dry.len(), 2, "{dry:?}");
        assert!(
            dry[0].starts_with(
                "dry run, nothing changed: would commit the tree 222222222222 of 111111111111 as \
                 \"Perfy 0.2.0 (2026-11-01)\" on top of github-snapshot 333333333333"
            ),
            "{dry:?}"
        );
        assert_eq!(dry[1], format!("the push would then be: {PUSH}"));
        let published = report(&Outcome::Published {
            plan: plan(),
            new: "4".repeat(40),
        });
        assert_eq!(published.len(), 2, "{published:?}");
        assert!(
            published[0].starts_with("github-snapshot moved from 333333333333 to 444444444444"),
            "{published:?}"
        );
        // N4-LIC-03: the review shows the committer too, which `git show --stat` alone leaves out.
        assert_eq!(
            published[1],
            format!(
                "review it (git show --stat --format=fuller github-snapshot), then the user pushes it: {PUSH}"
            )
        );
    }

    /// The previous snapshot as `git commit --amend` leaves it: its author kept, the repository's identity as its
    /// committer.
    fn amended_snapshot(dir: &Path) -> String {
        let first_tree = git(dir, &["rev-parse", "HEAD~2^{tree}"]);
        let mut cmd = crate::gitcmd::git(dir);
        cmd.args(["commit-tree", &first_tree, "-m", "Perfy (2026-10-19)"]);
        for (k, v) in &SNAPSHOT_ID[..2] {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("git runs");
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// N4-LIC-03: a previous snapshot whose committer is not a GitHub noreply address (after an amend), or whose
    /// author is not (the branch moved onto main), is refused in a dry run and in a real run: the message names the
    /// field, never the value, and the branch does not move.
    #[test]
    fn a_previous_snapshot_without_noreply_addresses_is_refused() {
        let Some(dir) = fixture("noreply") else {
            return;
        };
        let amended = amended_snapshot(&dir);
        assert_eq!(
            git(&dir, &["log", "-1", "--format=%ae|%ce", &amended]),
            "0+snapshot-author@users.noreply.github.com|main@example.invalid"
        );
        let on_main = git(&dir, &["rev-parse", "HEAD~1"]);
        for (previous, field) in [
            (amended.as_str(), "committer e-mail"),
            (on_main.as_str(), "author e-mail"),
        ] {
            git(&dir, &["update-ref", BRANCH, previous]);
            for dry_run in [true, false] {
                let refused = run_in(&dir, &options("HEAD", dry_run), "2026-11-01", no_problem);
                let Err(e) = &refused else {
                    panic!("not refused: {refused:?}");
                };
                assert!(
                    e.starts_with(&format!(
                        "the previous snapshot's {field} is not a GitHub noreply address"
                    )),
                    "{e}"
                );
                assert!(
                    !e.contains("example.invalid") && !e.contains("Main Author"),
                    "{e}"
                );
                assert_eq!(git(&dir, &["rev-parse", BRANCH]), previous);
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
