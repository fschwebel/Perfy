//! `cargo xtask snapshot --replay [--dry-run] [--start <rev>]` (docs/dev/publishing.md section 5): publishes each
//! main commit after the last published one as one commit on `github-snapshot`, in order. Each new commit has the
//! main commit's tree and message unchanged, the previous tip of `github-snapshot` as its only parent, the author and
//! committer of that tip (GitHub noreply addresses, never printed) and, as author and committer dates, 12:00:00 +0000
//! of the UTC day of the main commit's author date. Main, its commits and the git configuration stay untouched.
//!
//! The local ref [`STATE`] holds the last main commit already published. `--start <rev>` sets it once, only when the
//! tree of the `github-snapshot` tip is the tree of `<rev>` (the last aggregated snapshot was made from it). The
//! replay follows main's first-parent chain from that commit to `HEAD`, refuses merges, and refuses a commit whose
//! parent tree is not the tree of the tip it goes on (the public diff must equal the private one). It runs only in
//! the checkout of `main` (`HEAD` is [`MAIN`], R477-F5): from a track's worktree it would publish the track's
//! commits, which are not integrated, and move [`STATE`], which every worktree shares.
//!
//! Every check runs before anything is written: for each commit, the leak check of its message and of the files it
//! adds or changes, and the licence scan of those files; then the full leak check and licence scan of the final
//! tree, as `cargo xtask snapshot` does. The first commit with a finding stops the command, named by its short id and
//! the categories found (never the values, never its message). The commits are then created with
//! `git commit-tree`, and one `git update-ref --stdin` transaction moves the branch and [`STATE`] together, refused
//! when either moved meanwhile. It never pushes and never contacts the network. `--dry-run` lists what it would
//! replay, runs the checks and writes nothing.

use crate::index::IndexFile;
use crate::leak::Identifier;
use crate::snapshot::{BRANCH, PUSH, is_object_id, resolve, short};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// The local ref that holds the last main commit published on [`BRANCH`]. It is not under `refs/heads/`, so the
/// push of the branch never sends it.
pub const STATE: &str = "refs/perfy/published";

/// The branch whose first-parent chain is published.
pub const MAIN: &str = "refs/heads/main";

/// Seconds in a day, and noon.
const DAY: u64 = 86_400;
const NOON: u64 = 12 * 3600;

/// The options of `snapshot --replay`.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    /// The main commit the last aggregated snapshot was made from, which sets [`STATE`] once.
    pub start: Option<String>,
    /// List what would be replayed and run the checks; write nothing.
    pub dry_run: bool,
}

/// Whether the arguments of `snapshot` ask for the replay.
pub fn requested(args: &[String]) -> bool {
    args.iter().any(|a| a == "--replay")
}

/// Parses `snapshot --replay [--dry-run] [--start <rev>]`.
pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut replay = false;
    let mut start: Option<String> = None;
    let mut dry_run = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--replay" => {
                if replay {
                    return Err("--replay is given twice".to_owned());
                }
                replay = true;
            }
            "--start" => {
                let value = it.next().ok_or("--start needs a revision")?;
                if value.is_empty() || value.starts_with('-') {
                    return Err(format!("--start {value:?} is not a revision"));
                }
                if start.replace(value.clone()).is_some() {
                    return Err("--start is given twice".to_owned());
                }
            }
            "--dry-run" => {
                if dry_run {
                    return Err("--dry-run is given twice".to_owned());
                }
                dry_run = true;
            }
            other => {
                return Err(format!(
                    "unknown argument {other:?} (snapshot --replay takes --dry-run and --start <rev> only)"
                ));
            }
        }
    }
    if !replay {
        return Err("--replay is missing".to_owned());
    }
    Ok(Options { start, dry_run })
}

/// Noon UTC (seconds since 1970) of the UTC day of `seconds`, a commit's author time.
pub fn noon_utc(seconds: i64) -> Result<u64, String> {
    let seconds = u64::try_from(seconds)
        .map_err(|_| "an author date before 1970 is not replayed".to_owned())?;
    Ok(seconds / DAY * DAY + NOON)
}

/// What the replay reads of a main commit object.
#[derive(Debug, PartialEq, Eq)]
struct Commit {
    tree: String,
    parents: Vec<String>,
    /// The author time, seconds since 1970.
    author_time: i64,
    /// The `encoding` header, when there is one.
    encoding: Option<String>,
    /// The message, byte for byte.
    message: Vec<u8>,
}

/// Parses a raw commit object (`git cat-file commit`). Errors never quote the object: its author line holds an
/// e-mail address.
fn parse_commit(raw: &[u8]) -> Result<Commit, String> {
    let split = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .ok_or("the commit object has no message separator")?;
    let (headers, message) = (&raw[..split], &raw[split + 2..]);
    let headers =
        std::str::from_utf8(headers).map_err(|_| "the commit headers are not UTF-8".to_owned())?;
    let mut tree = None;
    let mut parents = Vec::new();
    let mut author_time = None;
    let mut encoding = None;
    for line in headers.split('\n') {
        if let Some(id) = line.strip_prefix("tree ") {
            tree = Some(id.to_owned());
        } else if let Some(id) = line.strip_prefix("parent ") {
            parents.push(id.to_owned());
        } else if let Some(author) = line.strip_prefix("author ") {
            let mut fields = author.rsplitn(3, ' ');
            let (_zone, time) = (fields.next(), fields.next());
            author_time = time.and_then(|t| t.parse::<i64>().ok());
            if author_time.is_none() {
                return Err("the commit's author date cannot be read".to_owned());
            }
        } else if let Some(name) = line.strip_prefix("encoding ") {
            encoding = Some(name.to_owned());
        }
    }
    let tree = tree
        .filter(|t| is_object_id(t))
        .ok_or("the commit has no tree")?;
    if !parents.iter().all(|p| is_object_id(p)) {
        return Err("the commit has a malformed parent".to_owned());
    }
    Ok(Commit {
        tree,
        parents,
        author_time: author_time.ok_or("the commit has no author")?,
        encoding,
        message: message.to_vec(),
    })
}

/// The raw object of the commit `id`.
fn read_commit(repo: &Path, id: &str) -> Result<Commit, String> {
    let out = crate::gitcmd::git(repo)
        .args(["cat-file", "commit", id])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("the commit {} cannot be read", short(id)));
    }
    parse_commit(&out.stdout).map_err(|e| format!("{}: {e}", short(id)))
}

/// What a check looks at.
pub enum Check<'a> {
    /// The message of one replayed commit.
    Message(&'a [u8]),
    /// The files one replayed commit adds or changes.
    Changed(&'a [IndexFile]),
    /// Every file of the final tree.
    Tree(&'a [IndexFile]),
}

/// One main commit to replay.
#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    /// The main commit (full id).
    pub commit: String,
    /// Its tree, the tree of the new commit.
    pub tree: String,
    /// The first line of its message, shown by `--dry-run`.
    pub subject: String,
    /// The author and committer date of the new commit: noon UTC, seconds since 1970.
    pub noon: u64,
}

impl Step {
    /// The date of the new commit as `git log` shows it in ISO form.
    pub fn date(&self) -> String {
        format!("{} 12:00:00 +0000", crate::changelog::utc_date(self.noon))
    }
}

/// What a replay publishes.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// The tip of [`BRANCH`] before the replay, the parent of the first new commit.
    pub previous: String,
    /// The last main commit already published.
    pub from: String,
    /// Whether [`STATE`] is created (`--start`) rather than moved.
    pub set_start: bool,
    pub steps: Vec<Step>,
}

/// What the command did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `--dry-run`: nothing changed.
    DryRun(Plan),
    /// The commits are made and the refs moved; `new` is the new tip of [`BRANCH`] (the previous one when nothing was
    /// replayed).
    Replayed { plan: Plan, new: String },
}

/// The main commits after `from` on the first-parent chain of `head`, oldest first, with their objects; refuses a
/// merge or a commit off that chain.
fn chain(repo: &Path, from: &str, head: &str) -> Result<Vec<(String, Commit)>, String> {
    let ancestor = crate::gitcmd::git(repo)
        .args(["merge-base", "--is-ancestor", from, head])
        .status()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !ancestor.success() {
        return Err(format!(
            "HEAD {} does not descend from the last published main commit {}",
            short(head),
            short(from)
        ));
    }
    let listed = crate::snapshot::git_text(
        repo,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("{from}..{head}"),
        ],
    )?;
    let mut out: Vec<(String, Commit)> = Vec::new();
    for id in listed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !is_object_id(id) {
            return Err("git rev-list printed no commit id".to_owned());
        }
        let commit = read_commit(repo, id)?;
        let expected = out.last().map_or(from, |(prev, _)| prev.as_str());
        match commit.parents.as_slice() {
            [parent] if parent == expected => {}
            [_] => {
                return Err(format!(
                    "{} is not on HEAD's first-parent chain after {} (a commit merged from a side branch): it is not \
                     replayed",
                    short(id),
                    short(from)
                ));
            }
            [] => return Err(format!("{} has no parent: it is not replayed", short(id))),
            _ => {
                return Err(format!(
                    "{} is a merge commit: the replay refuses merges (one public commit per main commit with one \
                     parent)",
                    short(id)
                ));
            }
        }
        out.push((id.to_owned(), commit));
    }
    Ok(out)
}

/// R477-F5: refuses unless `HEAD` is the branch [`MAIN`] (not another branch, not a detached `HEAD`).
fn require_main(repo: &Path) -> Result<(), String> {
    let out = crate::gitcmd::git(repo)
        .args(["symbolic-ref", "-q", "HEAD"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let head = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if out.status.success() && head == MAIN {
        return Ok(());
    }
    let what = if head.is_empty() {
        "a detached HEAD".to_owned()
    } else {
        head
    };
    Err(format!(
        "snapshot --replay publishes main's commits: run it in the checkout of main, not on {what}; nothing was \
         written"
    ))
}

/// Prepares and, unless `o.dry_run`, makes the replay on `repo`, after `check` found no problem in any message,
/// changed files or the final tree. Nothing is written unless every check passed.
pub fn run_in(
    repo: &Path,
    o: &Options,
    check: impl Fn(Check<'_>) -> Vec<String>,
) -> Result<Outcome, String> {
    crate::snapshot::require_clean(repo)?;
    require_main(repo)?;
    let previous = resolve(repo, &format!("{BRANCH}^{{commit}}"))?.ok_or_else(|| {
        format!("{BRANCH} does not exist: the first publication is made by hand (docs/dev/publishing.md section 4)")
    })?;
    let previous_tree = resolve(repo, &format!("{previous}^{{tree}}"))?
        .ok_or("the tree of the github-snapshot tip cannot be read")?;
    let identity = crate::snapshot::read_identity(repo, &previous)?;
    let state = resolve(repo, &format!("{STATE}^{{commit}}"))?;
    let (from, set_start) = match (&o.start, state) {
        (Some(_), Some(state)) => {
            return Err(format!(
                "{STATE} already holds {}: --start sets the starting point once",
                short(&state)
            ));
        }
        (None, None) => {
            return Err(format!(
                "{STATE} does not exist: set the starting point once with --start <main commit of the last \
                 aggregated snapshot> (docs/dev/publishing.md section 5)"
            ));
        }
        (None, Some(state)) => (state, false),
        (Some(start), None) => {
            let from = resolve(repo, &format!("{start}^{{commit}}"))?
                .ok_or_else(|| format!("--start {start:?} is not a commit"))?;
            let tree = resolve(repo, &format!("{from}^{{tree}}"))?
                .ok_or_else(|| format!("the tree of {} cannot be read", short(&from)))?;
            if tree != previous_tree {
                return Err(format!(
                    "the github-snapshot tip {} does not have the tree of {}: --start names the main commit the last \
                     aggregated snapshot was made from",
                    short(&previous),
                    short(&from)
                ));
            }
            (from, true)
        }
    };
    let head = resolve(repo, "HEAD^{commit}")?.ok_or("HEAD is not a commit")?;
    let commits = chain(repo, &from, &head)?;
    let mut tip_tree = previous_tree;
    let mut steps = Vec::with_capacity(commits.len());
    let mut messages = Vec::with_capacity(commits.len());
    for (id, commit) in commits {
        let parent = commit.parents.first().map_or("", String::as_str);
        let parent_tree = resolve(repo, &format!("{parent}^{{tree}}"))?
            .ok_or_else(|| format!("the parent tree of {} cannot be read", short(&id)))?;
        if parent_tree != tip_tree {
            return Err(format!(
                "the parent tree of {} is not the tree of the github-snapshot tip it would go on, so its public diff \
                 would differ from main's: nothing was written",
                short(&id)
            ));
        }
        if let Some(enc) = &commit.encoding
            && !enc.eq_ignore_ascii_case("utf-8")
            && !enc.eq_ignore_ascii_case("utf8")
        {
            return Err(format!(
                "{} has a message encoding other than UTF-8: it is not replayed",
                short(&id)
            ));
        }
        let mut problems = check(Check::Message(&commit.message));
        let changed = crate::index::changed_files(repo, &parent_tree, &commit.tree)?;
        problems.extend(check(Check::Changed(&changed)));
        if !problems.is_empty() {
            return Err(format!(
                "{} does not pass the checks, so nothing was written (neither it nor any commit before or after \
                 it):\n  {}",
                short(&id),
                problems.join("\n  ")
            ));
        }
        let subject = String::from_utf8_lossy(&commit.message)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        steps.push(Step {
            noon: noon_utc(commit.author_time).map_err(|e| format!("{}: {e}", short(&id)))?,
            tree: commit.tree.clone(),
            commit: id,
            subject,
        });
        messages.push(commit.message);
        tip_tree = commit.tree;
    }
    if !steps.is_empty() {
        let files = crate::index::tree_files(repo, &tip_tree)?;
        let problems = check(Check::Tree(&files));
        if !problems.is_empty() {
            return Err(format!(
                "the final tree, of {}, does not pass the checks, so nothing was written:\n  {}",
                short(&head),
                problems.join("\n  ")
            ));
        }
    }
    let plan = Plan {
        previous,
        from,
        set_start,
        steps,
    };
    if o.dry_run || (plan.steps.is_empty() && !plan.set_start) {
        return Ok(if o.dry_run {
            Outcome::DryRun(plan)
        } else {
            Outcome::Replayed {
                new: plan.previous.clone(),
                plan,
            }
        });
    }
    let mut tip = plan.previous.clone();
    for (step, message) in plan.steps.iter().zip(&messages) {
        tip = commit_tree(repo, &identity, step, &tip, message)?;
    }
    let published = plan
        .steps
        .last()
        .map_or(plan.from.as_str(), |s| s.commit.as_str());
    let mut transaction = String::new();
    if tip == plan.previous {
        // Nothing replayed (--start at HEAD): the state is set only while the branch is the one checked.
        transaction.push_str(&format!("verify {BRANCH} {}\n", plan.previous));
    } else {
        transaction.push_str(&format!("update {BRANCH} {tip} {}\n", plan.previous));
    }
    if plan.set_start {
        transaction.push_str(&format!("create {STATE} {published}\n"));
    } else {
        transaction.push_str(&format!("update {STATE} {published} {}\n", plan.from));
    }
    let moved = update_refs(repo, &transaction, plan.steps.len());
    if let Err(e) = moved {
        return Err(format!(
            "{BRANCH} or {STATE} moved meanwhile or cannot be updated, so both were left as they are (the {} new \
             commits are not referenced): {}",
            plan.steps.len(),
            identity.redact(&e)
        ));
    }
    Ok(Outcome::Replayed { plan, new: tip })
}

/// Creates the public commit of `step` on `parent`: its tree, its message byte for byte (on standard input, which
/// `git commit-tree` takes as is), the snapshot identity, and noon UTC of the day as author and committer date.
fn commit_tree(
    repo: &Path,
    identity: &crate::snapshot::Identity,
    step: &Step,
    parent: &str,
    message: &[u8],
) -> Result<String, String> {
    let date = format!("@{} +0000", step.noon);
    let mut cmd = crate::gitcmd::git(repo);
    cmd.args(["commit-tree", &step.tree, "-p", parent])
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    identity.set_env(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    let written = child
        .stdin
        .take()
        .ok_or("no stdin for git commit-tree")
        .map_err(str::to_owned)
        .and_then(|mut stdin| stdin.write_all(message).map_err(|e| e.to_string()));
    let made = child
        .wait_with_output()
        .map_err(|e| format!("git commit-tree: {e}"))?;
    if !made.status.success() || written.is_err() {
        return Err(format!(
            "git commit-tree failed for {}: {}",
            short(&step.commit),
            identity.redact(String::from_utf8_lossy(&made.stderr).trim())
        ));
    }
    let new = String::from_utf8_lossy(&made.stdout).trim().to_owned();
    if !is_object_id(&new) {
        return Err("git commit-tree printed no commit id".to_owned());
    }
    Ok(new)
}

/// Runs the `git update-ref --stdin` `transaction` (all of its updates or none); the error is git's message.
fn update_refs(repo: &Path, transaction: &str, count: usize) -> Result<(), String> {
    let mut child = crate::gitcmd::git(repo)
        .args([
            "update-ref",
            "-m",
            &format!("snapshot --replay: {count} commits"),
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let written = child
        .stdin
        .take()
        .ok_or("no stdin for git update-ref")
        .map_err(str::to_owned)
        .and_then(|mut stdin| {
            stdin
                .write_all(transaction.as_bytes())
                .map_err(|e| e.to_string())
        });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git update-ref: {e}"))?;
    if out.status.success() && written.is_ok() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// The checks of a replay with the identifiers `ids`: the leak check of a message, the leak check and the licence
/// scan of the files a commit changes, and the checks of `cargo xtask snapshot` on the final tree.
fn problems(what: Check<'_>, ids: &[Identifier]) -> Vec<String> {
    match what {
        Check::Message(message) => {
            // As for files (BC-21): no identifier is a problem, not a passing check.
            if ids.is_empty() {
                return vec!["no machine identifier to check the message against".to_owned()];
            }
            let found = crate::leak::found_in(message, ids);
            let mut out = Vec::new();
            if !found.is_empty() {
                out.push(format!("the message contains: {}", found.join(", ")));
            }
            out.extend(crate::conversation::problem("the message", message));
            out.extend(crate::installs::problem("the message", message));
            out
        }
        Check::Changed(files) => {
            let mut out = crate::leak::files_problems(files, ids);
            out.extend(crate::licence::changed_problems_in(files));
            out
        }
        Check::Tree(files) => crate::snapshot::tree_problems(files, ids),
    }
}

/// The lines the command prints for `outcome`. No e-mail and no identity: the plan holds none.
fn report(outcome: &Outcome) -> Vec<String> {
    let mut out = Vec::new();
    match outcome {
        Outcome::DryRun(plan) => {
            let start = if plan.set_start {
                format!(", after setting {STATE} to {}", short(&plan.from))
            } else {
                String::new()
            };
            if plan.steps.is_empty() {
                out.push(format!(
                    "dry run, nothing changed: nothing to replay after {}{start}",
                    short(&plan.from)
                ));
                return out;
            }
            out.push(format!(
                "dry run, nothing changed: would replay {} main commits after {} onto github-snapshot {}{start}, \
                 with the author and committer of that commit and these dates:",
                plan.steps.len(),
                short(&plan.from),
                short(&plan.previous)
            ));
            for s in &plan.steps {
                out.push(format!("  {} {} {}", short(&s.commit), s.date(), s.subject));
            }
            out.push(format!("the push would then be: {PUSH}"));
        }
        Outcome::Replayed { plan, new } => match plan.steps.last() {
            None if plan.set_start => out.push(format!(
                "{STATE} set to {}: nothing to replay",
                short(&plan.from)
            )),
            None => out.push(format!(
                "nothing to replay: main has no commit after {STATE} ({})",
                short(&plan.from)
            )),
            Some(last) => {
                out.push(format!(
                    "github-snapshot moved from {} to {}: {} commits replayed (main {}..{}); {STATE} is now {}",
                    short(&plan.previous),
                    short(new),
                    plan.steps.len(),
                    short(&plan.from),
                    short(&last.commit),
                    short(&last.commit)
                ));
                out.push(format!(
                    "review them (git log --stat --format=fuller {}..github-snapshot), then the user pushes them: \
                     {PUSH}",
                    short(&plan.previous)
                ));
            }
        },
    }
    out
}

/// The command on `repo` with `args`: the lines it prints, or why it refused. The identifiers come from `ids`
/// (this machine's in [`run`]), read once, when the first check needs them.
fn command(
    repo: &Path,
    args: &[String],
    ids: impl Fn() -> Result<Vec<Identifier>, String>,
) -> Result<Vec<String>, String> {
    let o = parse_args(args)?;
    let read: std::cell::OnceCell<Result<Vec<Identifier>, String>> = std::cell::OnceCell::new();
    let check = |what: Check<'_>| match read.get_or_init(&ids) {
        Ok(ids) => problems(what, ids),
        Err(e) => vec![e.clone()],
    };
    run_in(repo, &o, check).map(|outcome| report(&outcome))
}

pub fn run(args: &[String]) -> bool {
    // BC-3208: the private terms too, as at commit time and in `snapshot`.
    match command(
        &crate::repo_root(),
        args,
        crate::leak::read_identifiers_and_terms,
    ) {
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
    /// BC-3208: every path that publishes or packages the work reads the private terms, as the commit-time
    /// check does (`scrub` alone reads the identifiers only, by design: it replaces them in fixtures).
    #[test]
    fn publication_paths_read_the_private_terms() {
        let alone = [
            concat!("leak::read_identifiers", ")"),
            concat!("leak::read_identifiers", "()"),
        ];
        for (name, source) in [
            ("replay.rs", include_str!("replay.rs")),
            ("msi.rs", include_str!("msi.rs")),
            ("snapshot.rs", include_str!("snapshot.rs")),
        ] {
            assert!(
                source.contains("read_identifiers_and_terms"),
                "{name} reads no private term"
            );
            for a in alone {
                assert!(
                    !source.contains(a),
                    "{name} reads the identifiers alone: {a}"
                );
            }
        }
    }

    use super::*;
    use std::path::PathBuf;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn the_replay_takes_dry_run_and_start_only() {
        assert_eq!(
            parse_args(&strings(&["--replay"])),
            Ok(Options {
                start: None,
                dry_run: false
            })
        );
        assert_eq!(
            parse_args(&strings(&["--dry-run", "--replay", "--start", "abc123"])),
            Ok(Options {
                start: Some("abc123".to_owned()),
                dry_run: true
            })
        );
        for args in [
            &["--dry-run"][..],
            &["--replay", "--replay"],
            &["--replay", "--start"],
            &["--replay", "--start", "-x"],
            &["--replay", "--start", ""],
            &["--replay", "--start", "a", "--start", "b"],
            &["--replay", "--dry-run", "--dry-run"],
            &["--replay", "--commit", "HEAD"],
            &["--replay", "--version", "0.1.1"],
            &["--replay", "HEAD"],
        ] {
            assert!(parse_args(&strings(args)).is_err(), "{args:?}");
        }
        assert!(requested(&strings(&["--dry-run", "--replay"])));
        assert!(!requested(&strings(&["--dry-run", "--commit", "HEAD"])));
    }

    /// The date of a replayed commit is noon UTC of the UTC day of the author time, whatever the time of day.
    #[test]
    fn the_date_is_noon_utc_of_the_author_day() {
        assert_eq!(noon_utc(0), Ok(43_200));
        assert_eq!(noon_utc(86_399), Ok(43_200));
        assert_eq!(noon_utc(86_400), Ok(129_600));
        // 2026-11-08T22:30:00Z.
        let noon = noon_utc(1_794_177_000).expect("after 1970");
        assert_eq!(crate::changelog::utc_date(noon), "2026-11-08");
        assert_eq!(noon % DAY, NOON);
        assert!(noon_utc(-1).is_err());
    }

    /// The message is everything after the first blank line, byte for byte; continuation lines of a signature
    /// header are not headers.
    #[test]
    fn a_commit_object_is_read_with_its_exact_message() {
        let t = "1".repeat(40);
        let p = "2".repeat(40);
        let raw = format!(
            "tree {t}\nparent {p}\nauthor A U <a@example.invalid> 1778279400 +0100\ncommitter C <c@example.invalid> \
             1778300000 +0000\ngpgsig -----BEGIN SSH SIGNATURE-----\n parent {t}\n -----END SSH SIGNATURE-----\n\n\
             Subject  \n\nBody\n\n\n"
        );
        let c = parse_commit(raw.as_bytes()).expect("parses");
        assert_eq!(c.tree, t);
        assert_eq!(c.parents, std::slice::from_ref(&p));
        assert_eq!(c.author_time, 1_778_279_400);
        assert_eq!(c.encoding, None);
        assert_eq!(c.message, b"Subject  \n\nBody\n\n\n");
        let encoded =
            format!("tree {t}\nauthor A <a@example.invalid> 1 +0000\nencoding ISO-8859-1\n\nx\n");
        assert_eq!(
            parse_commit(encoded.as_bytes())
                .expect("parses")
                .encoding
                .as_deref(),
            Some("ISO-8859-1")
        );
        for bad in [
            format!("tree {t}\nauthor A <a@example.invalid> 1 +0000\n"),
            format!("tree {t}\n\nno author\n"),
            "author A <a@example.invalid> 1 +0000\n\nno tree\n".to_owned(),
            format!("tree {t}\nauthor A <a@example.invalid> x +0000\n\nbad time\n"),
            format!("tree {t}\nparent zz\nauthor A <a@example.invalid> 1 +0000\n\nbad parent\n"),
        ] {
            let err = parse_commit(bad.as_bytes()).expect_err("refused");
            assert!(!err.contains("example.invalid"), "{err}");
        }
    }

    // A temporary repository: main has c0 (the last aggregated snapshot was made from it), c1, c2 and c3; the
    // github-snapshot tip is c0's tree as one commit with no parent, by SNAPSHOT_ID.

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

    /// The fixture's snapshot identity: four distinct values, none of them the repository's own, with noreply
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

    /// A main commit of everything staged, with the message as given and the author date `date`; its committer
    /// date is another day, so that a replay that took it would be seen.
    fn commit(dir: &Path, message: &str, date: &str) -> String {
        let out = crate::gitcmd::git(dir)
            .args([
                "commit",
                "-q",
                "--allow-empty",
                "--cleanup=verbatim",
                "-m",
                message,
            ])
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", "2026-12-01T09:00:00+00:00")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        git(dir, &["rev-parse", "HEAD"])
    }

    fn write(dir: &Path, path: &str, content: &[u8]) {
        std::fs::write(dir.join(path), content).expect("write");
        git(dir, &["add", path]);
    }

    /// The main commits of the fixture, oldest first: c0, c1, c2, c3.
    struct Fixture {
        dir: PathBuf,
        main: Vec<String>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// The author dates of c1, c2 and c3 and the UTC day each gives.
    const DATES: [(&str, &str); 3] = [
        ("2026-11-08T23:30:00+01:00", "2026-11-08"),
        ("2026-11-08T23:30:00-02:00", "2026-11-09"),
        ("2026-11-10T00:00:00+00:00", "2026-11-10"),
    ];

    const MESSAGES: [&str; 3] = [
        "1 First\n",
        "2 Second, with a body  \n\nA body line with trailing spaces  \n\n- an item\n",
        "3 Third\n",
    ];

    fn fixture(name: &str) -> Option<Fixture> {
        if !git_available() {
            eprintln!("git is not on PATH: the replay test against a repository is skipped");
            return None;
        }
        let dir = std::env::temp_dir().join(format!("perfy-replay-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create");
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.name", "Main Author"]);
        git(&dir, &["config", "user.email", "main@example.invalid"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        write(&dir, "a.txt", b"0");
        let c0 = commit(&dir, "0 Start\n", "2026-11-01T10:00:00+00:00");
        let mut cmd = crate::gitcmd::git(&dir);
        cmd.args([
            "commit-tree",
            &format!("{c0}^{{tree}}"),
            "-m",
            "Perfy 0.1.0 (2026-11-01)",
        ]);
        for (k, v) in SNAPSHOT_ID {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("git runs");
        assert!(out.status.success());
        let first = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        git(&dir, &["update-ref", BRANCH, &first]);
        let mut main = vec![c0];
        write(&dir, "a.txt", b"1");
        main.push(commit(&dir, MESSAGES[0], DATES[0].0));
        write(&dir, "b.txt", b"two");
        main.push(commit(&dir, MESSAGES[1], DATES[1].0));
        git(&dir, &["rm", "-q", "b.txt"]);
        write(&dir, "a.txt", b"3");
        main.push(commit(&dir, MESSAGES[2], DATES[2].0));
        Some(Fixture { dir, main })
    }

    fn start(rev: &str, dry_run: bool) -> Options {
        Options {
            start: Some(rev.to_owned()),
            dry_run,
        }
    }

    fn resume() -> Options {
        Options {
            start: None,
            dry_run: false,
        }
    }

    fn no_problem(_: Check<'_>) -> Vec<String> {
        Vec::new()
    }

    /// The message of a commit, byte for byte.
    fn message(dir: &Path, id: &str) -> Vec<u8> {
        let out = crate::gitcmd::git(dir)
            .args(["cat-file", "commit", id])
            .output()
            .expect("git runs");
        parse_commit(&out.stdout).expect("parses").message
    }

    fn state(dir: &Path) -> Option<String> {
        resolve(dir, STATE).expect("git runs")
    }

    /// `git count-objects`: the loose objects, which a commit-tree would add to.
    fn objects(dir: &Path) -> String {
        git(dir, &["count-objects"])
    }

    /// Three main commits give three public commits, in order, each on the previous one: the main commit's tree and
    /// message byte for byte, the snapshot's noreply identity (not the repository's), and 12:00:00 +0000 of the UTC
    /// day of the main commit's author date as both dates. The state ref follows; a second run has nothing to
    /// replay, and a later main commit is replayed alone on top.
    #[test]
    fn three_main_commits_give_three_public_commits() {
        let Some(f) = fixture("three") else { return };
        let dir = &f.dir;
        let before = git(dir, &["rev-parse", BRANCH]);
        let outcome = run_in(dir, &start(&f.main[0], false), no_problem).expect("replayed");
        let Outcome::Replayed { plan, new } = &outcome else {
            panic!("not replayed: {outcome:?}");
        };
        assert_eq!(plan.steps.len(), 3);
        assert_eq!(git(dir, &["rev-parse", BRANCH]), *new);
        let public: Vec<String> = git(dir, &["rev-list", "--reverse", BRANCH])
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(public.len(), 4, "{public:?}");
        assert_eq!(public[0], before);
        for (i, id) in public.iter().enumerate().skip(1) {
            let main = &f.main[i];
            assert_eq!(
                git(dir, &["rev-list", "--parents", "-n", "1", id]),
                format!("{id} {}", public[i - 1])
            );
            assert_eq!(
                git(dir, &["rev-parse", &format!("{id}^{{tree}}")]),
                git(dir, &["rev-parse", &format!("{main}^{{tree}}")])
            );
            assert_eq!(message(dir, id), message(dir, main));
            assert_eq!(message(dir, id), MESSAGES[i - 1].as_bytes());
            assert_eq!(
                git(dir, &["log", "-1", "--format=%an|%ae|%cn|%ce", id]),
                "Snapshot Author|0+snapshot-author@users.noreply.github.com|Snapshot Committer|\
                 0+snapshot-committer@users.noreply.github.com"
            );
            let day = DATES[i - 1].1;
            assert_eq!(
                git(dir, &["log", "-1", "--format=%ai|%ci", id]),
                format!("{day} 12:00:00 +0000|{day} 12:00:00 +0000")
            );
        }
        assert_eq!(state(dir).as_deref(), Some(f.main[3].as_str()));
        let lines = report(&outcome);
        assert!(lines[0].contains("3 commits replayed"), "{lines:?}");
        assert!(lines.iter().all(|l| !l.contains('@')), "{lines:?}");
        assert!(lines[1].ends_with(PUSH), "{lines:?}");

        let again = run_in(dir, &resume(), no_problem).expect("nothing to do");
        assert!(
            matches!(&again, Outcome::Replayed { plan, new: same } if plan.steps.is_empty() && same == new),
            "{again:?}"
        );
        assert_eq!(git(dir, &["rev-parse", BRANCH]), *new);

        write(dir, "a.txt", b"4");
        let c4 = commit(dir, "4 Fourth\n", "2026-11-11T08:00:00+00:00");
        let Ok(Outcome::Replayed { new: fourth, .. }) = run_in(dir, &resume(), no_problem) else {
            panic!("the fourth commit was not replayed");
        };
        assert_eq!(
            git(dir, &["rev-list", "--parents", "-n", "1", &fourth]),
            format!("{fourth} {new}")
        );
        assert_eq!(message(dir, &fourth), b"4 Fourth\n");
        assert_eq!(state(dir), Some(c4));
    }

    /// A dry run lists each commit with its subject and the date it would get, and writes nothing: no commit
    /// object, no branch move, no state ref.
    #[test]
    fn a_dry_run_writes_nothing() {
        let Some(f) = fixture("dry") else { return };
        let dir = &f.dir;
        let before = git(dir, &["rev-parse", BRANCH]);
        let loose = objects(dir);
        let outcome = run_in(dir, &start(&f.main[0], true), no_problem).expect("planned");
        let Outcome::DryRun(plan) = &outcome else {
            panic!("not a dry run: {outcome:?}");
        };
        let listed: Vec<(&str, String, &str)> = plan
            .steps
            .iter()
            .map(|s| (s.commit.as_str(), s.date(), s.subject.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    f.main[1].as_str(),
                    "2026-11-08 12:00:00 +0000".to_owned(),
                    "1 First"
                ),
                (
                    f.main[2].as_str(),
                    "2026-11-09 12:00:00 +0000".to_owned(),
                    "2 Second, with a body  "
                ),
                (
                    f.main[3].as_str(),
                    "2026-11-10 12:00:00 +0000".to_owned(),
                    "3 Third"
                ),
            ]
        );
        let lines = report(&outcome);
        assert!(
            lines[0].starts_with("dry run, nothing changed: would replay 3 main commits"),
            "{lines:?}"
        );
        assert!(
            lines[0].contains(&format!("after setting {STATE}")),
            "{lines:?}"
        );
        assert_eq!(
            lines[2],
            format!(
                "  {} 2026-11-09 12:00:00 +0000 2 Second, with a body  ",
                short(&f.main[2])
            )
        );
        assert_eq!(git(dir, &["rev-parse", BRANCH]), before);
        assert_eq!(state(dir), None);
        assert_eq!(objects(dir), loose);
    }

    /// A merge on main's first-parent chain is refused before anything is written.
    #[test]
    fn a_merge_is_refused() {
        let Some(f) = fixture("merge") else { return };
        let dir = &f.dir;
        git(dir, &["checkout", "-q", "-b", "side"]);
        write(dir, "side.txt", b"side");
        commit(dir, "side\n", "2026-11-11T08:00:00+00:00");
        git(dir, &["checkout", "-q", "main"]);
        write(dir, "a.txt", b"4");
        commit(dir, "4 Fourth\n", "2026-11-11T09:00:00+00:00");
        git(dir, &["merge", "-q", "--no-ff", "-m", "Merge side", "side"]);
        let before = git(dir, &["rev-parse", BRANCH]);
        let loose = objects(dir);
        let refused = run_in(dir, &start(&f.main[0], false), no_problem);
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("is a merge commit")),
            "{refused:?}"
        );
        assert_eq!(git(dir, &["rev-parse", BRANCH]), before);
        assert_eq!(state(dir), None);
        assert_eq!(objects(dir), loose);
    }

    /// Refused before anything is written: --start whose tree is not the snapshot tip's; a state ref whose commit
    /// does not have the tip's tree (the first commit's parent tree differs); --start when the state ref exists; no
    /// state ref and no --start; a tip whose committer is not a noreply address.
    #[test]
    fn a_tree_mismatch_and_a_missing_or_second_start_are_refused() {
        let Some(f) = fixture("mismatch") else { return };
        let dir = &f.dir;
        let before = git(dir, &["rev-parse", BRANCH]);
        let wrong_start = run_in(dir, &start(&f.main[1], false), no_problem);
        assert!(
            wrong_start
                .as_ref()
                .is_err_and(|e| e.contains("does not have the tree of")),
            "{wrong_start:?}"
        );
        assert_eq!(state(dir), None);
        let missing = run_in(dir, &resume(), no_problem);
        assert!(
            missing
                .as_ref()
                .is_err_and(|e| e.contains("does not exist")),
            "{missing:?}"
        );
        git(dir, &["update-ref", STATE, &f.main[1]]);
        let mismatch = run_in(dir, &resume(), no_problem);
        assert!(
            mismatch.as_ref().is_err_and(|e| e.contains(&format!(
                "the parent tree of {} is not the tree of the github-snapshot tip",
                short(&f.main[2])
            ))),
            "{mismatch:?}"
        );
        let twice = run_in(dir, &start(&f.main[0], false), no_problem);
        assert!(
            twice
                .as_ref()
                .is_err_and(|e| e.contains("sets the starting point once")),
            "{twice:?}"
        );
        assert_eq!(git(dir, &["rev-parse", BRANCH]), before);
        assert_eq!(state(dir).as_deref(), Some(f.main[1].as_str()));
        git(dir, &["update-ref", "-d", STATE]);
        // The tip moved onto main: its tree matches c0, but its e-mails are the repository's.
        git(dir, &["update-ref", BRANCH, &f.main[0]]);
        let not_noreply = run_in(dir, &start(&f.main[0], true), no_problem);
        let Err(e) = &not_noreply else {
            panic!("not refused: {not_noreply:?}");
        };
        assert!(e.contains("is not a GitHub noreply address"), "{e}");
        assert!(
            !e.contains("example.invalid") && !e.contains("Main Author"),
            "{e}"
        );
    }

    /// Two synthetic identifiers, never this machine's.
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

    /// A message that holds an identifier stops the replay before anything is written, also for the clean commits
    /// before it: the error names the commit and the category, never the value.
    #[test]
    fn a_leak_in_a_message_stops_before_writing() {
        let Some(f) = fixture("message") else { return };
        let dir = &f.dir;
        write(dir, "a.txt", b"4");
        let c4 = commit(
            dir,
            "4 Fix\n\nSeen on AlicePerfy's machine.\n",
            "2026-11-11T08:00:00+00:00",
        );
        let before = git(dir, &["rev-parse", BRANCH]);
        let loose = objects(dir);
        for dry in [true, false] {
            let args = if dry {
                strings(&["--replay", "--dry-run", "--start", &f.main[0]])
            } else {
                strings(&["--replay", "--start", &f.main[0]])
            };
            let err = command(dir, &args, synthetic_ids).expect_err("refused");
            assert!(
                err.starts_with(&format!("{} does not pass the checks", short(&c4))),
                "{err}"
            );
            assert!(err.contains("the message contains: user name"), "{err}");
            assert!(!err.to_ascii_lowercase().contains("aliceperfy"), "{err}");
            assert!(!err.contains("4 Fix"), "{err}");
        }
        assert_eq!(git(dir, &["rev-parse", BRANCH]), before);
        assert_eq!(state(dir), None);
        assert_eq!(objects(dir), loose);
        // Without the leak, the same range passes the real checks of each commit (the final tree of the fixture
        // lacks the assets the full licence scan requires, so that check is left out here).
        let clean = fixture("message-clean").expect("git is available");
        let ids = synthetic_ids().expect("synthetic");
        let per_commit = |what: Check<'_>| match what {
            Check::Tree(_) => Vec::new(),
            other => problems(other, &ids),
        };
        let outcome = run_in(&clean.dir, &start(&clean.main[0], false), per_commit);
        assert!(
            matches!(&outcome, Ok(Outcome::Replayed { plan, .. }) if plan.steps.len() == 3),
            "{outcome:?}"
        );
    }

    /// A file that an intermediate commit adds and a later one removes is published by that commit, so it is
    /// checked even though the final tree is clean: the leak check and the licence scan of the changed files refuse
    /// it, by path and category.
    #[test]
    fn an_intermediate_commit_is_checked_on_its_changed_files() {
        let Some(f) = fixture("changed") else { return };
        let dir = &f.dir;
        write(dir, "notes.txt", b"built on QZ7K");
        write(dir, "x.dll", b"MZ\x90\x00");
        let c4 = commit(dir, "4 Notes\n", "2026-11-11T08:00:00+00:00");
        git(dir, &["rm", "-q", "notes.txt", "x.dll"]);
        commit(dir, "5 Remove the notes\n", "2026-11-11T09:00:00+00:00");
        let before = git(dir, &["rev-parse", BRANCH]);
        let err = command(
            dir,
            &strings(&["--replay", "--start", &f.main[0]]),
            synthetic_ids,
        )
        .expect_err("refused");
        assert!(
            err.starts_with(&format!("{} does not pass the checks", short(&c4))),
            "{err}"
        );
        let lines: Vec<&str> = err.lines().map(str::trim).collect();
        assert!(
            lines.contains(&"notes.txt contains: computer name"),
            "{err}"
        );
        assert!(
            lines.contains(&"x.dll: binary file is not on the allow-list"),
            "{err}"
        );
        assert!(!err.contains("a.txt"), "only the files c4 changes: {err}");
        assert!(!err.to_ascii_lowercase().contains("qz7k"), "{err}");
        assert_eq!(git(dir, &["rev-parse", BRANCH]), before);
        assert_eq!(state(dir), None);
    }

    /// When github-snapshot moves between its read and the update (here from inside the last check), the one
    /// transaction is refused: the branch keeps the commit it was moved to and the state ref is not created.
    #[test]
    fn a_branch_moved_meanwhile_is_refused() {
        let Some(f) = fixture("moved") else { return };
        let dir = &f.dir;
        let elsewhere = git(dir, &["rev-parse", BRANCH]);
        let other = {
            let mut cmd = crate::gitcmd::git(dir);
            cmd.args([
                "commit-tree",
                &format!("{}^{{tree}}", f.main[0]),
                "-p",
                &elsewhere,
                "-m",
                "other",
            ]);
            for (k, v) in SNAPSHOT_ID {
                cmd.env(k, v);
            }
            String::from_utf8_lossy(&cmd.output().expect("git runs").stdout)
                .trim()
                .to_owned()
        };
        let move_the_branch = |what: Check<'_>| {
            if matches!(what, Check::Tree(_)) {
                git(dir, &["update-ref", BRANCH, &other]);
            }
            Vec::new()
        };
        let outcome = run_in(dir, &start(&f.main[0], false), move_the_branch);
        assert!(
            outcome
                .as_ref()
                .is_err_and(|e| e.contains("moved meanwhile")),
            "{outcome:?}"
        );
        assert_eq!(git(dir, &["rev-parse", BRANCH]), other);
        assert_eq!(state(dir), None);
    }

    /// --start at HEAD replays nothing and sets the state ref; a dry run would only say so.
    #[test]
    fn a_start_at_head_only_sets_the_state() {
        let Some(f) = fixture("head") else { return };
        let dir = &f.dir;
        // The snapshot tip gets HEAD's tree, as an aggregated snapshot of HEAD would.
        let tip = {
            let mut cmd = crate::gitcmd::git(dir);
            cmd.args([
                "commit-tree",
                "HEAD^{tree}",
                "-p",
                BRANCH,
                "-m",
                "Perfy 0.2.0 (2026-11-10)",
            ]);
            for (k, v) in SNAPSHOT_ID {
                cmd.env(k, v);
            }
            String::from_utf8_lossy(&cmd.output().expect("git runs").stdout)
                .trim()
                .to_owned()
        };
        git(dir, &["update-ref", BRANCH, &tip]);
        let dry = run_in(dir, &start("HEAD", true), no_problem).expect("planned");
        assert_eq!(
            report(&dry),
            [format!(
                "dry run, nothing changed: nothing to replay after {}, after setting {STATE} to {}",
                short(&f.main[3]),
                short(&f.main[3])
            )]
        );
        assert_eq!(state(dir), None);
        let set = run_in(dir, &start("HEAD", false), no_problem).expect("set");
        assert_eq!(
            report(&set),
            [format!(
                "{STATE} set to {}: nothing to replay",
                short(&f.main[3])
            )]
        );
        assert_eq!(state(dir).as_deref(), Some(f.main[3].as_str()));
        assert_eq!(git(dir, &["rev-parse", BRANCH]), tip);
    }

    /// R477-F5: from a track's branch that descends from main, or on a detached HEAD, the replay refuses before it
    /// writes anything (no commit object, no branch move, no state ref); from main it replays.
    #[test]
    fn the_replay_runs_only_on_main() {
        let Some(f) = fixture("track") else { return };
        let dir = &f.dir;
        let before = git(dir, &["rev-parse", BRANCH]);
        git(dir, &["checkout", "-q", "-b", "track"]);
        write(dir, "a.txt", b"track");
        commit(dir, "5 A track commit\n", "2026-11-12T08:00:00+00:00");
        let loose = objects(dir);
        git(dir, &["checkout", "-q", "--detach", "main"]);
        let detached = run_in(dir, &start(&f.main[0], false), no_problem);
        git(dir, &["checkout", "-q", "track"]);
        let track = run_in(dir, &start(&f.main[0], false), no_problem);
        for refused in [&detached, &track] {
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|e| e.starts_with("snapshot --replay publishes main's commits")),
                "{refused:?}"
            );
        }
        assert!(
            track
                .as_ref()
                .is_err_and(|e| e.contains("not on refs/heads/track")),
            "{track:?}"
        );
        assert!(
            detached
                .as_ref()
                .is_err_and(|e| e.contains("not on a detached HEAD")),
            "{detached:?}"
        );
        assert_eq!(
            (git(dir, &["rev-parse", BRANCH]), state(dir), objects(dir)),
            (before, None, loose)
        );
        git(dir, &["checkout", "-q", "main"]);
        let Ok(Outcome::Replayed { plan, .. }) = run_in(dir, &start(&f.main[0], false), no_problem)
        else {
            panic!("main is replayed");
        };
        assert_eq!(plan.steps.len(), 3);
    }
}
