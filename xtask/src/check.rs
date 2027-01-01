//! The per-commit gate (`cargo xtask check`): formatting, lints, tests, doctests, the dependency
//! graph, embedded manifests, the elevated-test names, the build-environment pins and the PowerShell checks.
//!
//! Items 230-234 (decided 2026-11-12): the quick steps ([`crate::gatescope::QUICK_STEPS`]) run first
//! and a failure among them ends the gate before anything is built; the other steps and the tests are those the
//! next commit's changes need ([`crate::gatescope`]); `--full` runs every step and every test, the full tier
//! included, at the integration of parallel work, at the end of each series and before a release package is
//! built; one gate runs at a time on the PC (a second one waits, [`crate::checklock::acquire_machine`]).
//!
//! Item 235: a passing gate records what it checked ([`crate::gatestamp`]), which the pre-commit hook compares
//! with the commit; `--tree` checks a copy of the changes in the sibling worktree `<checkout>-gate` (its own
//! `target`), so the checkout can be edited while the gate runs, and records the result for the checkout.
//!
//! The gate checks the working tree. When paths differ from the index (unstaged edits, untracked
//! files), a commit of the index alone was not checked, so the gate lists them. With `--tree` the list is the
//! checkout's: the nested gate in `<checkout>-gate` (`--tree-copy`) lists nothing, since the copies there are unstaged
//! by construction (item 331).
//!
//! One gate runs at a time per target directory (`checklock`, BC-2916): a second one is refused at once,
//! before any step runs.
//!
//! The steps run in [`LANES`] (#213 GATE-SPEED): the steps that build into the target directory one after the
//! other, the others beside them, each step in its own process (`check --step <name>`) whose output is printed as
//! one block when it ends ([`crate::gaterun`]). `--no-cache` runs the PowerShell step even when its inputs equal
//! those of a passing run ([`crate::pscache`]).

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Every step, in the order of the summary.
pub const STEPS: [&str; 16] = [
    "env pins",
    "changelog",
    "documents",
    "fmt",
    "clippy",
    "tests",
    "doctests",
    "graph",
    "manifests",
    "elevated test names",
    "powershell",
    "cargo deny",
    "cargo vet",
    "dependency count",
    "leakcheck",
    "licence",
];

/// The lanes of the gate: the lanes run at the same time, the steps of a lane one after the other. The first lane
/// holds every step that builds into the target directory (they would only wait for each other's build lock);
/// the second the steps that read the manifests and the lock file; the PowerShell checks, the leak check and the
/// licence scan (which also reads the crates' sources for the third-party notices) run alone in theirs.
pub const LANES: [&[&str]; 7] = [
    &[
        "env pins",
        "clippy",
        "tests",
        "doctests",
        "manifests",
        "elevated test names",
    ],
    &[
        "fmt",
        "graph",
        "cargo deny",
        "cargo vet",
        "dependency count",
    ],
    &["powershell"],
    &["leakcheck"],
    &["licence"],
    &["changelog"],
    &["documents"],
];

/// The nextest profile of `--full` (`.config/nextest.toml`): the default one with a longer hang limit.
const FULL_PROFILE: &str = "full";

/// Item 333: the time limit of each step, in seconds, the one place that sets them. Past its limit a step's
/// process tree is killed and the step fails, so a hung process ends the gate instead of holding its locks. Each
/// limit is several times the step's normal duration (measured 2026-11-18: tests 350-500 s, powershell 75-110 s,
/// a cold clippy build several minutes, the other steps seconds to a minute or two), with room for a cold build
/// directory (`--tree`, a new worktree) and a loaded machine.
pub const STEP_LIMITS: [(&str, u64); 16] = [
    ("env pins", 120),
    ("changelog", 300),
    ("documents", 300),
    ("fmt", 600),
    ("clippy", 2400),
    ("tests", 3600),
    ("doctests", 1800),
    ("graph", 600),
    ("manifests", 900),
    ("elevated test names", 1800),
    ("powershell", 1800),
    ("cargo deny", 600),
    ("cargo vet", 900),
    ("dependency count", 300),
    ("leakcheck", 900),
    ("licence", 300),
];

/// `--full` runs the full-tier tests and builds more: its limits are this many times longer.
const FULL_FACTOR: u64 = 2;

/// How long the runner waits beyond a step's limit before it kills the step's process tree itself: the step
/// bounds its own external commands first and reports them by name; this is the backstop for a step that hangs
/// in its own code.
const BACKSTOP: Duration = Duration::from_secs(60);

/// The time limit of the step `name` (an unknown name gets the longest one).
pub fn limit_of(name: &str, full: bool) -> Duration {
    let secs = STEP_LIMITS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(3600, |(_, s)| *s);
    Duration::from_secs(if full { secs * FULL_FACTOR } else { secs })
}

/// How long the nested gate of a `--tree` run may take in all, the wait for another gate on this PC included
/// (every gate that holds the PC's lock is bounded by the step limits above).
const TREE_GATE_LIMIT: Duration = Duration::from_secs(6 * 3600);

fn cargo(args: &[&str], limit: Duration) -> Result<(), String> {
    let status = crate::gaterun::status_within(Command::new(env!("CARGO")).args(args), limit)
        .map_err(|e| format!("cannot run cargo {}: {e}", args.join(" ")))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {} failed", args.join(" ")))
    }
}

fn from_problems(problems: Vec<String>) -> Result<(), String> {
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n  "))
    }
}

fn see_above(ok: bool) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| "see above".to_owned())
}

/// The tests step: the default profile with the scope's filterset, or (`--full`) the full profile after checking
/// that every full-tier test still exists.
fn tests_step(repo: &Path, options: &Options) -> Result<(), String> {
    let mut args = vec!["nextest", "run", "--workspace", "--locked"];
    if options.full {
        full_tier_listed(repo, limit_of("tests", true))?;
        args.extend(["--profile", FULL_PROFILE]);
    }
    if let Some(filter) = &options.filter {
        args.extend(["-E", filter.as_str()]);
    }
    cargo(&args, limit_of("tests", options.full))
}

/// Item 233: every test of the full-tier list is a test of the workspace (a renamed one would silently run in no
/// tier but `--full`, and a stale name would hide nothing).
fn full_tier_listed(repo: &Path, limit: Duration) -> Result<(), String> {
    let tier = full_tier(repo)?;
    let Some(filter) = crate::gatescope::full_tier_filter(&tier) else {
        return Ok(());
    };
    let out = crate::gaterun::output_within(
        Command::new(env!("CARGO")).args([
            "nextest",
            "list",
            "--workspace",
            "--locked",
            "--message-format",
            "oneline",
            "--ignore-default-filter",
            "-E",
            &filter,
        ]),
        limit,
    )
    .map_err(|e| format!("cannot run cargo nextest list: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo nextest list failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let listed = String::from_utf8_lossy(&out.stdout);
    let missing: Vec<String> = tier
        .iter()
        .filter(|(binary, test)| {
            !listed
                .lines()
                .any(|l| l.trim() == format!("{binary} {test}"))
        })
        .map(|(binary, test)| format!("{binary} {test}"))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} lists tests that do not exist: {}",
            crate::gatescope::FULL_TIER_FILE,
            missing.join(", ")
        ))
    }
}

fn full_tier(repo: &Path) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(repo.join(crate::gatescope::FULL_TIER_FILE))
        .map_err(|e| format!("{}: {e}", crate::gatescope::FULL_TIER_FILE))?;
    crate::gatescope::parse_full_tier(&text)
}

/// Runs the step `name` in this process; `None` for an unknown name.
fn run_step(name: &str, repo: &Path, options: &Options) -> Option<Result<(), String>> {
    let use_cache = !options.no_cache;
    let limit = limit_of(name, options.full);
    Some(match name {
        "env pins" => from_problems(crate::envpins::gate_problems()),
        "fmt" => cargo(&["fmt", "--all", "--", "--check"], limit),
        "clippy" => cargo(
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--quiet",
                "--",
                "-D",
                "warnings",
            ],
            limit,
        ),
        // No --no-tests=pass: a filter mistake that selects no test must fail the gate.
        "tests" => tests_step(repo, options),
        "doctests" => cargo(
            &["test", "--doc", "--workspace", "--locked", "--quiet"],
            limit,
        ),
        "graph" => see_above(crate::graph::run()),
        "manifests" => see_above(crate::manifests::run()),
        // DEC-169: which elevated test may run in which staged batch, read from the crate's source, and the debug
        // test binary's own list compared with it.
        "elevated test names" => from_problems(crate::elevnames::gate(repo)),
        "powershell" => from_problems(crate::powershell::step(repo, use_cache)),
        "cargo deny" => cargo(&["deny", "--frozen", "check"], limit),
        // cargo-vet (0.10.2, 0.10.3) does not apply `[build] target` to its `cargo metadata` call, so the filter is
        // passed explicitly (docs/security/dependencies.md section 3.1).
        "cargo vet" => cargo(
            &[
                "vet",
                "--locked",
                "--frozen",
                crate::inventory::VET_PLATFORM_FILTER,
            ],
            limit,
        ),
        "dependency count" => from_problems(crate::inventory::problems(repo)),
        "leakcheck" => from_problems(crate::leak::leakcheck(repo)),
        "licence" => from_problems(crate::licence::problems(repo)),
        "changelog" => from_problems(crate::changelog::problems(repo)),
        "documents" => from_problems(crate::docrefs::problems(repo)),
        _ => return None,
    })
}

/// Paths of `git status --porcelain=v1` output whose working-tree state differs from the index.
fn drifted_paths(porcelain: &str) -> Vec<String> {
    porcelain
        .lines()
        .filter(|l| l.len() > 3 && l.as_bytes()[1] != b' ')
        .map(|l| l[3..].to_owned())
        .collect()
}

/// The closing note of a gate: the paths of `repo` that differ from its index, which a commit of the index alone
/// leaves out of what the gate checked.
fn drift_note(repo: &Path) {
    let drift = index_drift(repo);
    if drift.is_empty() {
        return;
    }
    println!(
        "check: note: {} path(s) differ from the index; a commit of the index alone was not checked:",
        drift.len()
    );
    for path in drift.iter().take(12) {
        println!("  {path}");
    }
    if drift.len() > 12 {
        println!("  ... and {} more", drift.len() - 12);
    }
}

fn index_drift(repo: &Path) -> Vec<String> {
    match crate::gaterun::output_within(
        crate::gitcmd::git(repo).args(["status", "--porcelain=v1", "--untracked-files=all"]),
        crate::gaterun::SHORT_LIMIT,
    ) {
        Ok(out) if out.status.success() => drifted_paths(&String::from_utf8_lossy(&out.stdout)),
        _ => vec!["(git status failed; the index could not be compared)".to_owned()],
    }
}

/// The options of `cargo xtask check [--full] [--no-cache]` (and of the internal `--step <name>` with the tests
/// step's `--filter <filterset>`).
#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    no_cache: bool,
    full: bool,
    tree: bool,
    /// The nested gate of `--tree`, in the gate worktree: no list of the paths that differ from the index (item 331).
    tree_copy: bool,
    step: Option<String>,
    filter: Option<String>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--no-cache" if !o.no_cache => o.no_cache = true,
            "--full" if !o.full => o.full = true,
            "--tree" if !o.tree => o.tree = true,
            "--tree-copy" if !o.tree_copy => o.tree_copy = true,
            "--filter" if o.filter.is_none() => {
                o.filter = Some(it.next().ok_or("--filter needs a filterset")?.clone());
            }
            "--step" if o.step.is_none() => {
                let name = it.next().ok_or("--step needs a step name")?;
                if !STEPS.contains(&name.as_str()) {
                    return Err(format!("unknown step {name:?}"));
                }
                o.step = Some(name.clone());
            }
            other => return Err(format!("unknown or repeated option {other:?}")),
        }
    }
    if o.tree && o.step.is_some() {
        return Err("--tree checks the whole gate, not one step".to_owned());
    }
    if o.tree && o.tree_copy {
        return Err("--tree-copy is the nested gate of --tree".to_owned());
    }
    if o.filter.is_some() && o.step.as_deref() != Some("tests") {
        return Err("--filter is an option of the tests step".to_owned());
    }
    Ok(o)
}

/// The lanes of `steps`: [`LANES`] with only those steps, empty lanes left out.
fn lanes_of(steps: &[&'static str]) -> Vec<Vec<&'static str>> {
    LANES
        .iter()
        .map(|lane| {
            lane.iter()
                .copied()
                .filter(|s| steps.contains(s))
                .collect::<Vec<_>>()
        })
        .filter(|lane| !lane.is_empty())
        .collect()
}

/// `cargo xtask check [--full] [--no-cache]`, and `--step <name>`: one step in this process (the gate's own step
/// processes).
pub fn run(args: &[String]) -> bool {
    let options = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("check: {e}");
            return false;
        }
    };
    let repo = crate::repo_root();
    if let Some(name) = &options.step {
        return match run_step(name, &repo, &options) {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                eprintln!("  {e}");
                false
            }
            None => {
                eprintln!("check: unknown step {name:?}");
                false
            }
        };
    }
    if options.tree {
        return run_in_gate_tree(&repo, &options);
    }
    // Held until the function returns (and by the operating system until the process ends).
    let _lock = match crate::checklock::acquire(&crate::checklock::target_dir(&repo)) {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("check: {e}");
            return false;
        }
    };
    // Item 234: one gate at a time on this PC; a second one waits (two gates fail each other's timing tests).
    let _machine = match crate::checklock::machine_dir() {
        Some(dir) => match crate::checklock::acquire_machine(
            &dir,
            std::time::Duration::from_secs(2),
            |who| println!("check: waiting for the other gate on this PC ({who})"),
        ) {
            Ok(lock) => Some(lock),
            Err(e) => {
                eprintln!("check: {e}");
                return false;
            }
        },
        None => None,
    };
    // Item 362: Cargo keeps the old outputs of every unit; above the limit the gate empties the build folder (under
    // both locks, so no other gate builds in it).
    let _ = crate::targetcap::keep_bounded(
        &crate::checklock::target_dir(&repo),
        crate::targetcap::LIMIT_BYTES,
        &mut std::io::stdout(),
    );
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("check: cannot find this program to run the steps: {e}");
            return false;
        }
    };
    // Item 235: what this gate checks, taken once the locks are held (R477-F11: the wait for another gate can last
    // minutes) and compared again before it is written; the scope is derived from its paths.
    let record = match crate::gatestamp::take(&repo) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("check: cannot record what is checked: {e}");
            return false;
        }
    };
    let changed: Vec<String> = record.entries.keys().cloned().collect();
    let scope = match crate::gatescope::current_of(&repo, options.full, changed) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("check: cannot tell what changed: {e}");
            return false;
        }
    };
    let filter = match full_tier(&repo) {
        Ok(tier) => scope.test_filter(&tier),
        Err(e) => {
            eprintln!("check: {e}");
            return false;
        }
    };
    let start = Instant::now();
    let selected: Vec<&'static str> = STEPS.iter().copied().filter(|s| scope.runs(s)).collect();
    let skipped: Vec<&'static str> = STEPS.iter().copied().filter(|s| !scope.runs(s)).collect();
    println!("check: {}", describe(&scope, filter.as_deref()));
    let limit_for = |name: &str| limit_of(name, options.full) + BACKSTOP;
    let command_for = |name: &str| {
        let mut command = Command::new(&exe);
        command.args(["check", "--step", name]);
        if options.no_cache {
            command.arg("--no-cache");
        }
        if options.full {
            command.arg("--full");
        }
        if name == "tests"
            && let Some(f) = &filter
        {
            command.args(["--filter", f]);
        }
        command
    };
    // Item 230: the quick steps first; the others only when every quick step passed.
    let quick: Vec<&'static str> = selected
        .iter()
        .copied()
        .filter(|s| crate::gatescope::QUICK_STEPS.contains(s))
        .collect();
    let rest: Vec<&'static str> = selected
        .iter()
        .copied()
        .filter(|s| !crate::gatescope::QUICK_STEPS.contains(s))
        .collect();
    let quick_lanes = lanes_of(&quick);
    let quick_refs: Vec<&[&str]> = quick_lanes.iter().map(Vec::as_slice).collect();
    println!(
        "check: {} quick step(s) first, then {} step(s); each step's output is shown when the step ends",
        quick.len(),
        rest.len()
    );
    let mut finished =
        crate::gaterun::run_lanes(&quick_refs, command_for, limit_for, &mut std::io::stdout());
    let quick_failed = !crate::gaterun::failed(&finished).is_empty();
    if !quick_failed && !rest.is_empty() {
        let rest_lanes = lanes_of(&rest);
        let rest_refs: Vec<&[&str]> = rest_lanes.iter().map(Vec::as_slice).collect();
        finished.extend(crate::gaterun::run_lanes(
            &rest_refs,
            command_for,
            limit_for,
            &mut std::io::stdout(),
        ));
    }
    finished.sort_by_key(|f| STEPS.iter().position(|s| *s == f.name));
    println!("check: summary");
    for name in STEPS {
        match finished.iter().find(|f| f.name == name) {
            Some(f) => println!(
                "  {:<20} {:<6} {:>7.1} s{}",
                f.name,
                if f.passed { "ok" } else { "FAILED" },
                f.secs,
                if f.timed_out { " (timed out)" } else { "" }
            ),
            None if skipped.contains(&name) => println!("  {name:<20} skipped (out of scope)"),
            None => println!("  {name:<20} not run (a quick step failed)"),
        }
    }
    if !options.tree_copy {
        drift_note(&repo);
    }
    let failed = crate::gaterun::failed(&finished);
    let wall = start.elapsed().as_secs_f64();
    let kind = if options.full { "full gate" } else { "gate" };
    if failed.is_empty() && finished.len() == selected.len() {
        println!(
            "check: all {} steps passed ({kind}; {} skipped as out of scope) ({wall:.1} s)",
            selected.len(),
            skipped.len()
        );
        // R477-F11: the steps may have checked an edit made while they ran; such a gate records nothing.
        if let Err(e) = crate::gatestamp::still(&repo, &record) {
            eprintln!(
                "check: the checked files changed while the gate ran ({e}); nothing was recorded: run the gate \
                 again (or use --tree, which checks a copy)"
            );
            return false;
        }
        if let Err(e) = crate::gatestamp::write(&repo, &record) {
            eprintln!("check: the gate passed but its record was not written: {e}");
            return false;
        }
        true
    } else if failed.is_empty() {
        eprintln!(
            "check: only {} of {} steps reported a result",
            finished.len(),
            selected.len()
        );
        false
    } else {
        eprintln!("check: failed steps: {} ({wall:.1} s)", failed.join(", "));
        false
    }
}

/// The sibling worktree of `--tree`: `<checkout>-gate` next to the checkout.
fn gate_tree_of(repo: &Path) -> Result<std::path::PathBuf, String> {
    let name = repo
        .file_name()
        .ok_or("the checkout has no folder name")?
        .to_string_lossy()
        .into_owned();
    let parent = repo.parent().ok_or("the checkout has no parent folder")?;
    Ok(parent.join(format!("{name}-gate")))
}

fn git_in(dir: &Path, args: &[&str]) -> Result<(), String> {
    let out = crate::gaterun::output_within(
        crate::gitcmd::git(dir).args(args),
        crate::gaterun::SHORT_LIMIT,
    )
    .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Copies a changed file into the gate worktree and dates it now. `std::fs::copy` keeps the source's modification
/// time on Windows, so an edit older than the gate worktree's last build looked up to date to cargo, which then
/// tested stale binaries (BC-20).
fn copy_fresh(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(to)?
        .set_modified(std::time::SystemTime::now())
}

/// Item 235: the gate in the sibling worktree. The checkout's `--tree` lock is taken (R477-F1: one `--tree` at a
/// time per checkout, so no second run refills the gate worktree under a running gate), the checkout's changes are
/// recorded, the gate worktree is set to the checkout's `HEAD` (created when missing, its untracked files removed,
/// its ignored `target` kept), the changed files are copied into it and the deleted ones removed; the gate worktree
/// must then hold exactly the recorded changes. The gate runs there; when it passes and the gate worktree still
/// holds exactly the recorded changes (R477-F1), the record is written for the checkout.
fn run_in_gate_tree(repo: &Path, options: &Options) -> bool {
    match run_in_gate_tree_with(repo, |tree| nested_gate(tree, options)) {
        Ok(passed) => passed,
        Err(e) => {
            eprintln!("check: {e}");
            false
        }
    }
}

/// The nested gate of `--tree`, in the gate worktree `tree`: whether it passed.
fn nested_gate(tree: &Path, options: &Options) -> Result<bool, String> {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(tree)
        .env_remove("CARGO_TARGET_DIR")
        .args(nested_args(options));
    let status = crate::gaterun::status_within(&mut command, TREE_GATE_LIMIT)
        .map_err(|e| format!("cannot run the gate in {}: {e}", tree.display()))?;
    Ok(status.success())
}

/// The arguments of the nested gate of `--tree`: `--tree-copy`, so that it does not list the copies it checks as
/// differing from the gate worktree's index (item 331), and the run's own options.
fn nested_args(options: &Options) -> Vec<&'static str> {
    let mut args = vec!["xtask", "check", "--tree-copy"];
    if options.full {
        args.push("--full");
    }
    if options.no_cache {
        args.push("--no-cache");
    }
    args
}

/// [`run_in_gate_tree`] with the nested gate `gate` (the tests pass a stand-in).
fn run_in_gate_tree_with(
    repo: &Path,
    gate: impl FnOnce(&Path) -> Result<bool, String>,
) -> Result<bool, String> {
    let tree = gate_tree_of(repo)?;
    // Held until the record is written (and by the operating system until the process ends).
    let _tree_lock = crate::checklock::acquire_tree(&crate::gatestamp::git_dir(repo)?)?;
    let record = crate::gatestamp::take(repo)?;
    fill_gate_tree(repo, &tree, &record)?;
    let copied = crate::gatestamp::take(&tree)?;
    if copied != record {
        return Err("the gate worktree does not hold exactly the checkout's changes".to_owned());
    }
    println!(
        "check: {} change(s) of {} copied to {}; the checkout may be edited meanwhile",
        record.entries.len(),
        repo.display(),
        tree.display()
    );
    if !gate(&tree)? {
        return Ok(false);
    }
    crate::gatestamp::still(&tree, &record).map_err(|e| {
        format!(
            "the gate worktree {} changed while its gate ran ({e}); nothing was recorded",
            tree.display()
        )
    })?;
    crate::gatestamp::write(repo, &record)?;
    println!("check: recorded for {} (gate-stamp)", repo.display());
    drift_note(repo);
    Ok(true)
}

/// Sets the gate worktree `tree` to the record's `HEAD` (created when missing, its untracked files removed) and
/// copies the recorded changes of `repo` into it.
fn fill_gate_tree(
    repo: &Path,
    tree: &Path,
    record: &crate::gatestamp::Stamp,
) -> Result<(), String> {
    if !tree.join(".git").exists() {
        println!("check: creating the gate worktree {}", tree.display());
        git_in(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                &tree.to_string_lossy(),
                &record.head,
            ],
        )?;
    }
    git_in(
        tree,
        &["checkout", "--detach", "--force", "--quiet", &record.head],
    )?;
    git_in(tree, &["clean", "-fdq"])?;
    for (path, id) in &record.entries {
        let to = tree.join(path);
        match id {
            Some(_) => {
                if let Some(dir) = to.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                copy_fresh(&repo.join(path), &to).map_err(|e| format!("{path}: {e}"))?;
            }
            None => {
                if to.is_file() {
                    std::fs::remove_file(&to).map_err(|e| format!("{path}: {e}"))?;
                }
            }
        }
    }
    Ok(())
}

/// One line on what this run checks.
fn describe(scope: &crate::gatescope::Scope, filter: Option<&str>) -> String {
    if scope.full {
        return "full gate: every step and every test, the full tier included".to_owned();
    }
    let tests = match filter {
        Some(f) if f.len() > 160 => format!("tests filtered ({} characters)", f.len()),
        Some(f) => format!("tests: {f}"),
        None => "every test".to_owned(),
    };
    let packages: Vec<&str> = scope.packages.iter().map(String::as_str).collect();
    format!(
        "{} changed path(s); packages: {}; {}{}",
        scope.changed.len(),
        if packages.is_empty() {
            "none".to_owned()
        } else {
            packages.join(", ")
        },
        if scope.whole {
            "workspace configuration changed, every step; "
        } else if scope.gate {
            "the gate changed, every step; "
        } else {
            ""
        },
        tests
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstaged_and_untracked_paths_are_drift_but_staged_ones_are_not() {
        let porcelain = "M  staged.rs\n M unstaged.rs\nMM both.rs\n?? new.rs\nA  added.rs\n";
        assert_eq!(
            drifted_paths(porcelain),
            ["unstaged.rs", "both.rs", "new.rs"]
        );
    }

    /// BC-20: a change copied into the gate worktree is dated at the copy, not at its edit, so cargo rebuilds it
    /// even when the gate worktree was built after the edit.
    #[test]
    fn a_change_copied_into_the_gate_worktree_is_dated_now() {
        let dir =
            std::env::temp_dir().join(format!("perfy-xtask-copy-fresh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let (from, to) = (dir.join("edited.rs"), dir.join("copied.rs"));
        std::fs::write(&from, "fn edited() {}\n").expect("write");
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&from)
            .expect("open")
            .set_modified(old)
            .expect("date the edit");
        let before = std::time::SystemTime::now() - std::time::Duration::from_secs(2);
        copy_fresh(&from, &to).expect("copy");
        let dated = std::fs::metadata(&to)
            .and_then(|m| m.modified())
            .expect("mtime");
        let same = std::fs::read(&to).expect("read") == std::fs::read(&from).expect("read");
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!((same, dated >= before), (true, true));
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let out = crate::gitcmd::git(dir)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A checkout `co` in `scratch` with one commit of `a.txt` ("one") and `a.txt` edited to "two"; its gate
    /// worktree is `co-gate` beside it.
    fn checkout(scratch: &Path) -> std::path::PathBuf {
        let co = scratch.join("co");
        std::fs::create_dir_all(&co).expect("create");
        git_ok(&co, &["init", "-q"]);
        git_ok(&co, &["config", "core.autocrlf", "false"]);
        std::fs::write(co.join("a.txt"), b"one\n").expect("write");
        git_ok(&co, &["add", "a.txt"]);
        git_ok(
            &co,
            &[
                "-c",
                "user.name=Tree Test",
                "-c",
                "user.email=tree-test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "one",
            ],
        );
        std::fs::write(co.join("a.txt"), b"two\n").expect("edit");
        co
    }

    /// R477-F1: a second `--tree` of the same checkout, started while the first one's gate runs (after more edits),
    /// is refused before it touches the gate worktree; the first gate keeps checking the content it copied and
    /// records that content.
    #[test]
    fn a_second_tree_run_is_refused_while_the_first_one_runs() {
        let scratch = crate::scratch::Scratch::at("xtask-tree", "second");
        let co = checkout(&scratch);
        let mut second = None;
        let passed = run_in_gate_tree_with(&co, |tree| {
            std::fs::write(co.join("a.txt"), b"three\n").expect("edit during the gate");
            second = Some(run_in_gate_tree_with(&co, |_| Ok(true)));
            Ok(std::fs::read(tree.join("a.txt")).expect("read") == b"two\n")
        });
        assert_eq!(passed, Ok(true));
        let second = second.expect("the second run was tried");
        assert!(
            second
                .as_ref()
                .is_err_and(|e| e.starts_with("another cargo xtask check --tree of this checkout")),
            "{second:?}"
        );
        let record = crate::gatestamp::parse(
            &std::fs::read_to_string(crate::gatestamp::path(&co).expect("path")).expect("record"),
        )
        .expect("parses");
        std::fs::write(co.join("a.txt"), b"two\n").expect("back to the checked content");
        assert_eq!(crate::gatestamp::still(&co, &record), Ok(()));
    }

    /// R477-F1: when the gate worktree's content changes while its gate runs (a refill by a process that does not
    /// take the lock, such as an older xtask), the gate's pass is not recorded for the checkout.
    #[test]
    fn a_gate_worktree_refilled_during_its_gate_records_nothing() {
        let scratch = crate::scratch::Scratch::at("xtask-tree", "refilled");
        let co = checkout(&scratch);
        let result = run_in_gate_tree_with(&co, |tree| {
            std::fs::write(tree.join("a.txt"), b"refilled\n").expect("refill");
            Ok(true)
        });
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("changed while its gate ran (a.txt changed)")),
            "{result:?}"
        );
        assert!(!crate::gatestamp::path(&co).expect("path").exists());
    }

    #[test]
    fn every_step_is_in_exactly_one_lane() {
        let mut laned: Vec<&str> = LANES.iter().flat_map(|l| l.iter().copied()).collect();
        laned.sort_unstable();
        let mut steps = STEPS.to_vec();
        steps.sort_unstable();
        assert_eq!(laned, steps);
    }

    /// The steps of the build lane keep the gate's order (each reuses what the one before built).
    #[test]
    fn the_build_lane_keeps_the_gate_order() {
        let positions: Vec<usize> = LANES[0]
            .iter()
            .map(|s| STEPS.iter().position(|x| x == s).expect("a step"))
            .collect();
        assert!(positions.is_sorted(), "{positions:?}");
    }

    /// Item 333: every step has exactly one time limit, none is shorter than a minute, `--full` doubles it, and
    /// the list holds no step that does not exist.
    #[test]
    fn every_step_has_one_time_limit() {
        for step in STEPS {
            let listed = STEP_LIMITS.iter().filter(|(n, _)| *n == step).count();
            assert_eq!(listed, 1, "{step}");
            assert!(limit_of(step, false) >= Duration::from_secs(60), "{step}");
            assert_eq!(limit_of(step, true), limit_of(step, false) * 2, "{step}");
        }
        assert!(STEP_LIMITS.iter().all(|(n, _)| STEPS.contains(n)));
        assert_eq!(STEP_LIMITS.len(), STEPS.len());
    }

    #[test]
    fn an_unknown_step_is_refused() {
        let repo = crate::repo_root();
        assert!(run_step("no such step", &repo, &Options::default()).is_none());
    }

    /// Item 230: every quick step is a step, and the quick steps have lanes of their own.
    #[test]
    fn the_quick_steps_are_steps_with_lanes() {
        for q in crate::gatescope::QUICK_STEPS {
            assert!(STEPS.contains(&q), "{q}");
        }
        let lanes = lanes_of(&crate::gatescope::QUICK_STEPS);
        let laned: usize = lanes.iter().map(Vec::len).sum();
        assert_eq!(laned, crate::gatescope::QUICK_STEPS.len());
        assert!(lanes.iter().all(|l| !l.is_empty()));
    }

    #[test]
    fn options_are_parsed() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(parse(&[]), Ok(Options::default()));
        assert_eq!(
            parse(&args(&["--no-cache", "--step", "powershell"])),
            Ok(Options {
                no_cache: true,
                step: Some("powershell".to_owned()),
                ..Options::default()
            })
        );
        for step in STEPS {
            assert!(parse(&args(&["--step", step])).is_ok(), "{step}");
        }
        assert_eq!(
            parse(&args(&[
                "--full",
                "--step",
                "tests",
                "--filter",
                "rdeps(=perfy)"
            ])),
            Ok(Options {
                full: true,
                step: Some("tests".to_owned()),
                filter: Some("rdeps(=perfy)".to_owned()),
                ..Options::default()
            })
        );
        assert!(parse(&args(&["--filter", "x"])).is_err());
        assert!(parse(&args(&["--step", "fmt", "--filter", "x"])).is_err());
        assert!(parse(&args(&["--full", "--full"])).is_err());
        assert_eq!(
            parse(&args(&["--tree", "--full"])),
            Ok(Options {
                tree: true,
                full: true,
                ..Options::default()
            })
        );
        assert!(parse(&args(&["--tree", "--step", "fmt"])).is_err());
        assert_eq!(
            parse(&args(&["--tree-copy", "--full"])),
            Ok(Options {
                tree_copy: true,
                full: true,
                ..Options::default()
            })
        );
        assert!(parse(&args(&["--tree", "--tree-copy"])).is_err());
        assert!(parse(&args(&["--tree-copy", "--tree-copy"])).is_err());
        assert!(parse(&args(&["--no-cache", "--no-cache"])).is_err());
        assert!(parse(&args(&["--step"])).is_err());
        assert!(parse(&args(&["--step", "nope"])).is_err());
        assert!(parse(&args(&["--fast"])).is_err());
    }

    #[test]
    fn the_nested_gate_of_tree_lists_no_copied_file_and_keeps_the_options() {
        assert_eq!(
            nested_args(&Options::default()),
            ["xtask", "check", "--tree-copy"]
        );
        assert_eq!(
            nested_args(&Options {
                tree: true,
                full: true,
                no_cache: true,
                ..Options::default()
            }),
            ["xtask", "check", "--tree-copy", "--full", "--no-cache"]
        );
        let nested = nested_args(&Options::default())
            .into_iter()
            .skip(2)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(
            parse(&nested).map(|o| o.tree_copy),
            Ok(true),
            "the nested gate parses its own arguments"
        );
    }
}
