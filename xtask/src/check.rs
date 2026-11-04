//! The per-commit gate (`cargo xtask check`): formatting, lints, tests, doctests, the dependency
//! graph, embedded manifests, the elevated-test names, the build-environment pins and the PowerShell checks.
//!
//! The gate checks the working tree. When paths differ from the index (unstaged edits, untracked
//! files), a commit of the index alone was not checked, so the gate lists them.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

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

pub fn run() -> bool {
    let repo = crate::repo_root();
    type Step<'a> = (&'a str, Box<dyn Fn() -> Result<(), String> + 'a>);
    let steps: Vec<Step> = vec![
        (
            "env pins",
            Box::new(|| from_problems(crate::envpins::current_problems())),
        ),
        (
            "fmt",
            Box::new(|| cargo(&["fmt", "--all", "--", "--check"])),
        ),
        (
            "clippy",
            Box::new(|| {
                cargo(&[
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--locked",
                    "--quiet",
                    "--",
                    "-D",
                    "warnings",
                ])
            }),
        ),
        (
            "tests",
            Box::new(|| {
                // No --no-tests=pass: a filter mistake that selects no test must fail the gate.
                cargo(&["nextest", "run", "--workspace", "--locked"])
            }),
        ),
        (
            "doctests",
            Box::new(|| cargo(&["test", "--doc", "--workspace", "--locked", "--quiet"])),
        ),
        (
            "graph",
            Box::new(|| {
                crate::graph::run()
                    .then_some(())
                    .ok_or_else(|| "see above".to_owned())
            }),
        ),
        (
            "manifests",
            Box::new(|| {
                crate::manifests::run()
                    .then_some(())
                    .ok_or_else(|| "see above".to_owned())
            }),
        ),
        (
            // DEC-169: which elevated test may run in which staged batch, read from the crate's source, and the
            // debug test binary's own list compared with it.
            "elevated test names",
            Box::new(|| from_problems(crate::elevnames::gate(&repo))),
        ),
        (
            "powershell",
            Box::new(|| from_problems(crate::powershell::problems(&repo))),
        ),
        (
            "cargo deny",
            Box::new(|| cargo(&["deny", "--frozen", "check"])),
        ),
        (
            "cargo vet",
            Box::new(|| {
                // cargo-vet 0.10.2 does not apply `[build] target` to its `cargo metadata` call, so the
                // platform filter is passed explicitly (docs/security/dependencies.md section 3.1).
                cargo(&[
                    "vet",
                    "--locked",
                    "--frozen",
                    crate::inventory::VET_PLATFORM_FILTER,
                ])
            }),
        ),
        (
            "dependency count",
            Box::new(|| from_problems(crate::inventory::problems(&repo))),
        ),
        (
            "leakcheck",
            Box::new(|| from_problems(crate::leak::leakcheck(&repo))),
        ),
        (
            "licence",
            Box::new(|| from_problems(crate::licence::problems(&repo))),
        ),
    ];
    let mut failed = Vec::new();
    for (name, step) in &steps {
        let start = Instant::now();
        match step() {
            Ok(()) => println!("check: {name} ok ({:.1} s)", start.elapsed().as_secs_f64()),
            Err(e) => {
                eprintln!("check: {name} FAILED\n  {e}");
                failed.push(*name);
            }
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
    if failed.is_empty() {
        println!("check: all {} steps passed", steps.len());
        true
    } else {
        eprintln!("check: failed steps: {}", failed.join(", "));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::drifted_paths;

    #[test]
    fn unstaged_and_untracked_paths_are_drift_but_staged_ones_are_not() {
        let porcelain = "M  staged.rs\n M unstaged.rs\nMM both.rs\n?? new.rs\nA  added.rs\n";
        assert_eq!(
            drifted_paths(porcelain),
            ["unstaged.rs", "both.rs", "new.rs"]
        );
    }
}
