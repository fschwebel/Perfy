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
//! files), a commit of the index alone was not checked, so the gate lists them.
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
use std::time::Instant;

/// Every step, in the order of the summary.
pub const STEPS: [&str; 15] = [
    "env pins",
    "changelog",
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
/// licence scan read only the working tree or the index and run alone in theirs.
pub const LANES: [&[&str]; 6] = [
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
];

/// The nextest profile of `--full` (`.config/nextest.toml`): the default one with a longer hang limit.
const FULL_PROFILE: &str = "full";

fn cargo(args: &[&str]) -> Result<(), String> {
    let status = Command::new(env!("CARGO"))
        .args(args)
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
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
        full_tier_listed(repo)?;
        args.extend(["--profile", FULL_PROFILE]);
    }
    if let Some(filter) = &options.filter {
        args.extend(["-E", filter.as_str()]);
    }
    cargo(&args)
}

/// Item 233: every test of the full-tier list is a test of the workspace (a renamed one would silently run in no
/// tier but `--full`, and a stale name would hide nothing).
fn full_tier_listed(repo: &Path) -> Result<(), String> {
    let tier = full_tier(repo)?;
    let Some(filter) = crate::gatescope::full_tier_filter(&tier) else {
        return Ok(());
    };
    let out = Command::new(env!("CARGO"))
        .args([
            "nextest",
            "list",
            "--workspace",
            "--locked",
            "--message-format",
            "oneline",
            "--ignore-default-filter",
            "-E",
            &filter,
        ])
        .output()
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
    Some(match name {
        "env pins" => from_problems(crate::envpins::current_problems()),
        "fmt" => cargo(&["fmt", "--all", "--", "--check"]),
        "clippy" => cargo(&[
            "clippy",
            "--workspace",
            "--all-targets",
            "--locked",
            "--quiet",
            "--",
            "-D",
            "warnings",
        ]),
        // No --no-tests=pass: a filter mistake that selects no test must fail the gate.
        "tests" => tests_step(repo, options),
        "doctests" => cargo(&["test", "--doc", "--workspace", "--locked", "--quiet"]),
        "graph" => see_above(crate::graph::run()),
        "manifests" => see_above(crate::manifests::run()),
        // DEC-169: which elevated test may run in which staged batch, read from the crate's source, and the debug
        // test binary's own list compared with it.
        "elevated test names" => from_problems(crate::elevnames::gate(repo)),
        "powershell" => from_problems(crate::powershell::step(repo, use_cache)),
        "cargo deny" => cargo(&["deny", "--frozen", "check"]),
        // cargo-vet 0.10.2 does not apply `[build] target` to its `cargo metadata` call, so the platform filter is
        // passed explicitly (docs/security/dependencies.md section 3.1).
        "cargo vet" => cargo(&[
            "vet",
            "--locked",
            "--frozen",
            crate::inventory::VET_PLATFORM_FILTER,
        ]),
        "dependency count" => from_problems(crate::inventory::problems(repo)),
        "leakcheck" => from_problems(crate::leak::leakcheck(repo)),
        "licence" => from_problems(crate::licence::problems(repo)),
        "changelog" => from_problems(crate::changelog::problems(repo)),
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

fn index_drift(repo: &Path) -> Vec<String> {
    match crate::gitcmd::git(repo)
        .args(["status", "--porcelain=v1", "--untracked-files=all"])
        .output()
    {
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
    // Item 235: what this gate checks, taken before any step (an edit made meanwhile is not covered).
    let record = match crate::gatestamp::take(&repo) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("check: cannot record what is checked: {e}");
            return false;
        }
    };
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
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("check: cannot find this program to run the steps: {e}");
            return false;
        }
    };
    let scope = match crate::gatescope::current(&repo, options.full) {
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
    let mut finished = crate::gaterun::run_lanes(&quick_refs, command_for, &mut std::io::stdout());
    let quick_failed = !crate::gaterun::failed(&finished).is_empty();
    if !quick_failed && !rest.is_empty() {
        let rest_lanes = lanes_of(&rest);
        let rest_refs: Vec<&[&str]> = rest_lanes.iter().map(Vec::as_slice).collect();
        finished.extend(crate::gaterun::run_lanes(
            &rest_refs,
            command_for,
            &mut std::io::stdout(),
        ));
    }
    finished.sort_by_key(|f| STEPS.iter().position(|s| *s == f.name));
    println!("check: summary");
    for name in STEPS {
        match finished.iter().find(|f| f.name == name) {
            Some(f) => println!(
                "  {:<20} {:<6} {:>7.1} s",
                f.name,
                if f.passed { "ok" } else { "FAILED" },
                f.secs
            ),
            None if skipped.contains(&name) => println!("  {name:<20} skipped (out of scope)"),
            None => println!("  {name:<20} not run (a quick step failed)"),
        }
    }
    let drift = index_drift(&repo);
    if !drift.is_empty() {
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
    let failed = crate::gaterun::failed(&finished);
    let wall = start.elapsed().as_secs_f64();
    let kind = if options.full { "full gate" } else { "gate" };
    if failed.is_empty() && finished.len() == selected.len() {
        println!(
            "check: all {} steps passed ({kind}; {} skipped as out of scope) ({wall:.1} s)",
            selected.len(),
            skipped.len()
        );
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
    let out = crate::gitcmd::git(dir)
        .args(args)
        .output()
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

/// Item 235: the gate in the sibling worktree. The checkout's changes are recorded, the gate worktree is set to the
/// checkout's `HEAD` (created when missing, its untracked files removed, its ignored `target` kept), the changed
/// files are copied into it and the deleted ones removed; the gate worktree must then hold exactly the recorded
/// changes. The gate runs there; when it passes, the record is written for the checkout.
fn run_in_gate_tree(repo: &Path, options: &Options) -> bool {
    let result = (|| -> Result<bool, String> {
        let record = crate::gatestamp::take(repo)?;
        let tree = gate_tree_of(repo)?;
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
            &tree,
            &["checkout", "--detach", "--force", "--quiet", &record.head],
        )?;
        git_in(&tree, &["clean", "-fdq"])?;
        for (path, id) in &record.entries {
            let to = tree.join(path);
            match id {
                Some(_) => {
                    if let Some(dir) = to.parent() {
                        std::fs::create_dir_all(dir)
                            .map_err(|e| format!("{}: {e}", dir.display()))?;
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
        let copied = crate::gatestamp::take(&tree)?;
        if copied != record {
            return Err(
                "the gate worktree does not hold exactly the checkout's changes".to_owned(),
            );
        }
        println!(
            "check: {} change(s) of {} copied to {}; the checkout may be edited meanwhile",
            record.entries.len(),
            repo.display(),
            tree.display()
        );
        let mut command = Command::new(env!("CARGO"));
        command
            .current_dir(&tree)
            .env_remove("CARGO_TARGET_DIR")
            .args(["xtask", "check"]);
        if options.full {
            command.arg("--full");
        }
        if options.no_cache {
            command.arg("--no-cache");
        }
        let status = command
            .status()
            .map_err(|e| format!("cannot run the gate in {}: {e}", tree.display()))?;
        if status.success() {
            crate::gatestamp::write(repo, &record)?;
            println!("check: recorded for {} (gate-stamp)", repo.display());
        }
        Ok(status.success())
    })();
    match result {
        Ok(passed) => passed,
        Err(e) => {
            eprintln!("check: {e}");
            false
        }
    }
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
        assert!(parse(&args(&["--no-cache", "--no-cache"])).is_err());
        assert!(parse(&args(&["--step"])).is_err());
        assert!(parse(&args(&["--step", "nope"])).is_err());
        assert!(parse(&args(&["--fast"])).is_err());
    }
}
