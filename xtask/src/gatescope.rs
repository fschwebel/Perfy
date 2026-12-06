//! What the per-commit gate checks (items 230-233, decided 2026-11-12).
//!
//! The per-commit gate (`cargo xtask check`) checks what the next commit changes: the paths that differ from
//! `HEAD` (staged, unstaged, deleted) and the new files that are not ignored. From them:
//!
//! - the packages whose tests run: each package a changed path belongs to, and each package whose Rust sources
//!   name a changed file outside the packages (a compiled-in document such as `CHANGELOG.md`, a fixture under
//!   `tests/`, a document a test reads), with [`EXTRA_READERS`] for the readers that walk a folder; the tests are
//!   those of these packages and of every package that depends on them (nextest `rdeps`);
//! - the steps: the quick steps always; clippy, doctests, the graph, the manifests and the elevated-test names
//!   when a package is affected; the dependency checks (cargo deny, cargo vet, the dependency count) when a
//!   manifest changes; the PowerShell checks when a script changes. A change to the gate itself (`xtask`) runs
//!   every step.
//!
//! - the packages whose sources compile in a file of another package (`include_str!`, `include_bytes!`,
//!   `include!` and `#[path]` with a literal relative path, resolved from the including file, item 341), or name
//!   its path in a string literal (a test that reads another package's source at run time): a change to that file
//!   tests them too. The mapping is per file: another file of the same package does not.
//!
//! A change to the workspace's configuration ([`WHOLE_WORKSPACE`]) checks everything, as `--full` does.
//! `cargo xtask check --full` checks everything and also runs the full-tier tests ([`FULL_TIER_FILE`]): at the
//! integration of parallel work (DEC-191), at the end of each series and before a release package is built.

use std::collections::BTreeSet;
use std::path::Path;

/// Paths whose change checks the whole workspace: the workspace manifest and lock file, the toolchain and the
/// build, lint, test and supply-chain configuration.
pub const WHOLE_WORKSPACE: [&str; 9] = [
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "deny.toml",
    "clippy.toml",
    "rustfmt.toml",
    ".cargo/",
    ".config/",
    "supply-chain/",
];

/// Readers that a file-name match cannot find: a test that walks a whole folder (path prefix, package).
pub const EXTRA_READERS: [(&str, &str); 1] = [
    // `advice::rules_tests` reads every script under scripts/ for the commands that advice names.
    ("scripts/", "perfy-analyze"),
];

/// The list of the full-tier tests (item 233): run by `cargo xtask check --full` only.
pub const FULL_TIER_FILE: &str = ".config/full-tier.txt";

/// The quick steps: run first, and the gate stops before the others when one fails (item 230).
pub const QUICK_STEPS: [&str; 5] = ["env pins", "fmt", "leakcheck", "licence", "changelog"];

/// One workspace package: its name and its folder (repository-relative, forward slashes, ending with `/`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub dir: String,
}

/// What a gate run checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    /// Everything, the full-tier tests included (`--full`).
    pub full: bool,
    /// Every step and every package's tests (a workspace configuration change), without the full tier.
    pub whole: bool,
    /// The packages whose tests (with their dependents') run.
    pub packages: BTreeSet<String>,
    /// A manifest changed: the dependency checks run.
    pub manifests: bool,
    /// A PowerShell script or module changed.
    pub powershell: bool,
    /// The gate's own code changed: every step runs.
    pub gate: bool,
    /// The changed paths.
    pub changed: Vec<String>,
}

impl Scope {
    /// Whether the step `name` runs.
    pub fn runs(&self, name: &str) -> bool {
        if self.full || self.whole || self.gate || QUICK_STEPS.contains(&name) {
            return true;
        }
        let code = !self.packages.is_empty();
        match name {
            "clippy" | "tests" | "doctests" | "graph" | "manifests" | "elevated test names" => code,
            "cargo deny" | "cargo vet" | "dependency count" => self.manifests,
            "powershell" => self.powershell,
            _ => true,
        }
    }

    /// The nextest filterset of the tests step: `None` runs every test of the default profile.
    pub fn test_filter(&self, full_tier: &[(String, String)]) -> Option<String> {
        if self.full {
            return None;
        }
        let excluded = full_tier_filter(full_tier);
        let selected = if self.whole || self.gate && self.packages.is_empty() {
            None
        } else {
            Some(
                self.packages
                    .iter()
                    .map(|p| format!("rdeps(={p})"))
                    .collect::<Vec<_>>()
                    .join(" | "),
            )
        };
        match (selected, excluded) {
            (None, None) => None,
            (Some(s), None) => Some(s),
            (None, Some(e)) => Some(format!("not ({e})")),
            (Some(s), Some(e)) => Some(format!("({s}) & not ({e})")),
        }
    }
}

/// The filterset that matches the full-tier tests: `(binary_id(=b) & test(=t)) | ...`; `None` for none.
pub fn full_tier_filter(tests: &[(String, String)]) -> Option<String> {
    if tests.is_empty() {
        return None;
    }
    Some(
        tests
            .iter()
            .map(|(binary, test)| format!("(binary_id(={binary}) & test(={test}))"))
            .collect::<Vec<_>>()
            .join(" | "),
    )
}

/// Parses the full-tier list: `#` comments, blank lines, and `<binary id> <test name>` rows as nextest prints
/// them (`perfy::ui_faults every_page_draws_hostile_data`).
pub fn parse_full_tier(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(binary), Some(test), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!(
                "{FULL_TIER_FILE}:{}: expected `<binary id> <test name>`",
                i + 1
            ));
        };
        // A filterset character in a name would change the expression.
        let plain = |s: &str| {
            s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-' | '/'))
        };
        if !plain(binary) || !plain(test) {
            return Err(format!(
                "{FULL_TIER_FILE}:{}: unexpected character in {line:?}",
                i + 1
            ));
        }
        out.push((binary.to_owned(), test.to_owned()));
    }
    Ok(out)
}

/// Whether `path` is under the workspace configuration ([`WHOLE_WORKSPACE`]).
fn whole_workspace(path: &str) -> bool {
    WHOLE_WORKSPACE.iter().any(|w| {
        if w.ends_with('/') {
            path.starts_with(w)
        } else {
            path == *w
        }
    })
}

/// The file name of a repository path.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The scope of the changed paths `changed`, given the workspace packages, each package's Rust sources
/// (`sources`: package name, source text) and the files they compile in (`includes`: package name, repository
/// path, see [`includes_of`]).
pub fn scope_of(
    changed: &[String],
    packages: &[Package],
    sources: &[(String, String)],
    includes: &[(String, String)],
) -> Scope {
    let mut s = Scope {
        changed: changed.to_vec(),
        ..Scope::default()
    };
    for path in changed {
        if whole_workspace(path) {
            s.whole = true;
            continue;
        }
        // Item 341: a package that includes this very file, or names its path, is a reader whatever package owns it.
        for (package, included) in includes {
            if included == path {
                s.packages.insert(package.clone());
            }
        }
        // Not xtask: its tests name many paths (this module's among them) and the gate runs whole when it changes.
        for (package, text) in sources {
            if package != "xtask" && names_path(text, path) {
                s.packages.insert(package.clone());
            }
        }
        if path.ends_with(".ps1") || path.ends_with(".psm1") || path.ends_with(".psd1") {
            s.powershell = true;
        }
        let owner = packages
            .iter()
            .filter(|p| path.starts_with(&p.dir))
            .max_by_key(|p| p.dir.len());
        if let Some(p) = owner {
            s.packages.insert(p.name.clone());
            if p.name == "xtask" {
                s.gate = true;
            }
            if file_name(path) == "Cargo.toml" {
                s.manifests = true;
            }
            continue;
        }
        let name = file_name(path);
        for (package, text) in sources {
            if text.contains(name) {
                s.packages.insert(package.clone());
            }
        }
        for (prefix, package) in EXTRA_READERS {
            if path.starts_with(prefix) {
                s.packages.insert(package.to_owned());
            }
        }
    }
    s
}

/// Whether `text` holds the path `path` (repository-relative, forward slashes) as a whole string literal, in full
/// or without its leading `crates/` (how a test names a sibling package's file next to `CARGO_MANIFEST_DIR/..`).
fn names_path(text: &str, path: &str) -> bool {
    let quoted = |p: &str| text.contains(&format!("\"{p}\""));
    quoted(path) || path.strip_prefix("crates/").is_some_and(quoted)
}

/// Resolves the relative path `target` as seen from the file `file` (both repository-relative, forward slashes):
/// `None` when it leaves the repository, is absolute, or is empty.
fn resolve_from(file: &str, target: &str) -> Option<String> {
    if target.is_empty() || target.starts_with('/') || target.contains(':') || target.contains('\\')
    {
        return None;
    }
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The repository paths that the Rust source `text` of the file `file` compiles in: the literal argument of
/// `include_str!`, `include_bytes!` and `include!`, and of `#[path = "..."]`, resolved from the file's folder. A
/// path that is not a plain literal (`concat!`, `env!`) or that leaves the repository is left out.
pub fn includes_of(file: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for marker in ["include_str!", "include_bytes!", "include!", "#[path"] {
        for (at, _) in text.match_indices(marker) {
            let rest = text.get(at + marker.len()..).unwrap_or_default();
            let rest = rest.trim_start();
            let rest = if marker == "#[path" {
                rest.strip_prefix('=')
            } else {
                rest.strip_prefix('(')
            };
            let Some(rest) = rest.map(str::trim_start).and_then(|r| r.strip_prefix('"')) else {
                continue;
            };
            let Some((target, _)) = rest.split_once('"') else {
                continue;
            };
            if let Some(resolved) = resolve_from(file, target) {
                out.push(resolved);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The workspace packages: `xtask` and every `crates/<dir>/Cargo.toml`, named by its first `name =` line.
pub fn packages(repo: &Path) -> Result<Vec<Package>, String> {
    let mut out = vec![Package {
        name: "xtask".to_owned(),
        dir: "xtask/".to_owned(),
    }];
    let crates = repo.join("crates");
    let mut dirs: Vec<_> = std::fs::read_dir(&crates)
        .map_err(|e| format!("{}: {e}", crates.display()))?
        .filter_map(Result::ok)
        .filter(|e| e.path().join("Cargo.toml").is_file())
        .collect();
    dirs.sort_by_key(std::fs::DirEntry::file_name);
    for d in dirs {
        let manifest = std::fs::read_to_string(d.path().join("Cargo.toml"))
            .map_err(|e| format!("{}: {e}", d.path().display()))?;
        let name = manifest
            .lines()
            .find_map(|l| {
                let (key, value) = l.split_once('=')?;
                (key.trim() == "name").then(|| value.trim().trim_matches('"').to_owned())
            })
            .ok_or_else(|| format!("{}: no package name", d.path().display()))?;
        out.push(Package {
            name,
            dir: format!("crates/{}/", d.file_name().to_string_lossy()),
        });
    }
    Ok(out)
}

/// `text` without its comment lines (`//`, `///`, `//!`): a file name in a comment is a reference for the reader,
/// not a read (item 230: AGENTS.md and testing.md, named in many comments, selected every package).
fn code_lines(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// Pairs of a package name and a text or a repository path.
type Pairs = Vec<(String, String)>;

/// The Rust sources of every package (`target` folders skipped), comment lines left out, as (package, text), and
/// the files they compile in, as (package, repository path) ([`includes_of`]).
pub fn sources(repo: &Path, packages: &[Package]) -> (Pairs, Pairs) {
    fn walk(repo: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.filter_map(Result::ok) {
            let path = e.path();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                if e.file_name() != "target" {
                    walk(repo, &path, out);
                }
            } else if path.extension().is_some_and(|x| x == "rs")
                && let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(relative) = path.strip_prefix(repo)
            {
                out.push((
                    relative.to_string_lossy().replace('\\', "/"),
                    code_lines(&text),
                ));
            }
        }
    }
    let mut out = Vec::new();
    let mut includes = Vec::new();
    for p in packages {
        let mut files = Vec::new();
        walk(repo, &repo.join(&p.dir), &mut files);
        for (file, text) in &files {
            for target in includes_of(file, text) {
                includes.push((p.name.clone(), target));
            }
        }
        let texts: Vec<&str> = files.iter().map(|(_, t)| t.as_str()).collect();
        out.push((p.name.clone(), texts.join("\n")));
    }
    (out, includes)
}

/// The paths the next commit changes: those that differ from `HEAD` (staged, unstaged or deleted) and the new
/// files that are not ignored.
pub fn changed_paths(repo: &Path) -> Result<Vec<String>, String> {
    let run = |args: &[&str]| -> Result<Vec<String>, String> {
        let out = crate::gaterun::output_within(
            crate::gitcmd::git(repo).args(args),
            crate::gaterun::SHORT_LIMIT,
        )
        .map_err(|e| format!("cannot run git: {e}"))?;
        if !out.status.success() {
            return Err(format!("git {} failed", args.join(" ")));
        }
        Ok(out
            .stdout
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect())
    };
    let mut paths = run(&["diff", "--name-only", "-z", "--no-renames", "HEAD"])?;
    for p in run(&["ls-files", "-z", "--others", "--exclude-standard"])? {
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    paths.sort();
    Ok(paths)
}

/// The scope of the changed paths `changed` of the repository (the paths of the gate's record, R477-F11); `full`
/// checks everything.
pub fn current_of(repo: &Path, full: bool, changed: Vec<String>) -> Result<Scope, String> {
    if full {
        return Ok(Scope {
            full: true,
            ..Scope::default()
        });
    }
    let packages = packages(repo)?;
    let (sources, includes) = sources(repo, &packages);
    Ok(scope_of(&changed, &packages, &sources, &includes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkgs() -> Vec<Package> {
        [
            "perfy",
            "perfy-model",
            "perfy-analyze",
            "perfy-broker",
            "xtask",
        ]
        .iter()
        .map(|n| Package {
            name: (*n).to_owned(),
            dir: if *n == "xtask" {
                "xtask/".to_owned()
            } else {
                format!("crates/{n}/")
            },
        })
        .collect()
    }

    fn srcs() -> Vec<(String, String)> {
        vec![
            (
                "perfy".to_owned(),
                r#"include_str!("../../../../CHANGELOG.md")"#.to_owned(),
            ),
            (
                "perfy-broker".to_owned(),
                r#"include_str!("../../installer/perfy.wxs")"#.to_owned(),
            ),
            (
                "perfy-model".to_owned(),
                "docs/design/metrics.md".to_owned(),
            ),
            (
                "xtask".to_owned(),
                r#"pub const FILE: &str = "CHANGELOG.md";"#.to_owned(),
            ),
        ]
    }

    /// The files the test packages compile in: `perfy-broker` includes a file of `perfy-model` and one of its own
    /// folder, `perfy-analyze` includes a file of `perfy-broker` through `#[path]`.
    fn incs() -> Vec<(String, String)> {
        [
            ("perfy-broker", "crates/perfy-model/src/wire.rs"),
            ("perfy-broker", "crates/perfy-broker/src/own.rs"),
            ("perfy-analyze", "crates/perfy-broker/tests/support/scan.rs"),
        ]
        .iter()
        .map(|(p, f)| ((*p).to_owned(), (*f).to_owned()))
        .collect()
    }

    fn scope(paths: &[&str]) -> Scope {
        let changed: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        scope_of(&changed, &pkgs(), &srcs(), &incs())
    }

    fn names(s: &Scope) -> Vec<&str> {
        s.packages.iter().map(String::as_str).collect()
    }

    /// Item 231: a change inside a package tests that package (and its dependents, through the filter).
    #[test]
    fn a_package_change_tests_that_package() {
        let s = scope(&["crates/perfy-model/src/power.rs"]);
        assert_eq!(names(&s), ["perfy-model"]);
        assert!(
            s.runs("clippy") && s.runs("tests") && !s.runs("cargo vet") && !s.runs("powershell")
        );
        assert_eq!(s.test_filter(&[]).as_deref(), Some("rdeps(=perfy-model)"));
    }

    /// Item 232: a docs-only change runs the quick steps and only the tests of the packages that read the file.
    #[test]
    fn a_docs_change_tests_only_its_readers() {
        let s = scope(&["CHANGELOG.md", "docs/dev/PROGRESS.md"]);
        assert_eq!(names(&s), ["perfy", "xtask"]);
        let s = scope(&["docs/dev/PROGRESS.md"]);
        assert!(names(&s).is_empty());
        for quick in QUICK_STEPS {
            assert!(s.runs(quick), "{quick}");
        }
        for skipped in [
            "clippy",
            "tests",
            "doctests",
            "cargo deny",
            "cargo vet",
            "powershell",
        ] {
            assert!(!s.runs(skipped), "{skipped}");
        }
    }

    /// Item 231: a file outside the packages tests the packages that name it, and a folder walker is listed.
    #[test]
    fn a_file_outside_the_packages_tests_its_readers() {
        assert_eq!(names(&scope(&["installer/perfy.wxs"])), ["perfy-broker"]);
        assert_eq!(names(&scope(&["docs/design/metrics.md"])), ["perfy-model"]);
        let s = scope(&["scripts/dev/notify.ps1"]);
        assert_eq!(names(&s), ["perfy-analyze"]);
        assert!(s.powershell && s.runs("powershell"));
    }

    /// A manifest change runs the dependency checks; the workspace configuration checks everything; a change to
    /// the gate (xtask) runs every step.
    #[test]
    fn manifests_configuration_and_the_gate_widen_the_scope() {
        let s = scope(&["crates/perfy/Cargo.toml"]);
        assert!(s.manifests && s.runs("cargo vet") && s.runs("dependency count"));
        for path in [
            "Cargo.lock",
            ".config/nextest.toml",
            "supply-chain/audits.toml",
            "rust-toolchain.toml",
        ] {
            let s = scope(&[path]);
            assert!(
                s.whole && s.runs("powershell") && s.runs("cargo deny"),
                "{path}"
            );
            assert_eq!(s.test_filter(&[]), None, "{path}");
        }
        let s = scope(&["xtask/src/check.rs"]);
        assert!(s.gate && s.runs("powershell") && s.runs("cargo vet"));
        assert_eq!(s.test_filter(&[]).as_deref(), Some("rdeps(=xtask)"));
    }

    /// Item 233: the full-tier tests are left out of every per-commit run and run with --full.
    #[test]
    fn the_full_tier_is_left_out_except_with_full() {
        let tier = parse_full_tier(
            "# heavy\n\nperfy::ui_faults every_page_draws_hostile_data\nperfy-store jobs::tests::a_crash\n",
        )
        .unwrap();
        let s = scope(&["crates/perfy/src/main.rs"]);
        assert_eq!(
            s.test_filter(&tier).as_deref(),
            Some(
                "(rdeps(=perfy)) & not ((binary_id(=perfy::ui_faults) & test(=every_page_draws_hostile_data)) | \
                 (binary_id(=perfy-store) & test(=jobs::tests::a_crash)))"
            )
        );
        let whole = scope(&["Cargo.lock"]);
        assert!(whole.test_filter(&tier).unwrap().starts_with("not ("));
        let full = Scope {
            full: true,
            ..Scope::default()
        };
        assert_eq!(full.test_filter(&tier), None);
        assert!(parse_full_tier("one-field\n").is_err());
        assert!(parse_full_tier("perfy a | b\n").is_err());
        assert!(parse_full_tier("perfy a(b)\n").is_err());
    }

    /// Item 341: a change to a file that another package includes tests that package too; another file of the
    /// including package's neighbour does not (the mapping is per file).
    #[test]
    fn a_file_another_package_includes_tests_that_package_too() {
        let s = scope(&["crates/perfy-model/src/wire.rs"]);
        assert_eq!(names(&s), ["perfy-broker", "perfy-model"]);
        assert_eq!(
            s.test_filter(&[]).as_deref(),
            Some("rdeps(=perfy-broker) | rdeps(=perfy-model)")
        );
        let s = scope(&["crates/perfy-broker/tests/support/scan.rs"]);
        assert_eq!(names(&s), ["perfy-analyze", "perfy-broker"]);
        let s = scope(&["crates/perfy-model/src/power.rs"]);
        assert_eq!(names(&s), ["perfy-model"]);
        assert!(!s.gate && !s.whole);
    }

    /// Item 341: a test that names a sibling package's file in a string literal reads it at run time, whole or
    /// without `crates/`; a longer path or the xtask package's own literals do not count.
    #[test]
    fn a_path_named_in_a_literal_makes_its_package_a_reader() {
        let sources = vec![
            (
                "perfy".to_owned(),
                "let t = arms(\"perfy-analyze/src/advice/rules.rs\");".to_owned(),
            ),
            (
                "xtask".to_owned(),
                "const A: &str = \"crates/perfy-model/src/power.rs\";".to_owned(),
            ),
        ];
        let scope = |path: &str| scope_of(&[path.to_owned()], &pkgs(), &sources, &[]);
        assert_eq!(
            names(&scope("crates/perfy-analyze/src/advice/rules.rs")),
            ["perfy", "perfy-analyze"]
        );
        assert_eq!(
            names(&scope("crates/perfy-analyze/src/advice/rules_more.rs")),
            ["perfy-analyze"]
        );
        assert_eq!(
            names(&scope("crates/perfy-model/src/power.rs")),
            ["perfy-model"]
        );
    }

    /// Item 341: the include forms and how their paths resolve.
    #[test]
    fn includes_are_found_and_resolved_from_the_including_file() {
        let text = [
            "let a = include_str!(\"../../../perfy-collector/src/layout.rs\");",
            "let b = include_bytes!(\n    \"../../../../tests/fixtures/t.ptrace\"\n);",
            "#[path = \"../../../perfy-collector/tests/support/scan.rs\"]",
            "include!(\"gen.rs\");",
            "let c = include_str!(concat!(env!(\"OUT_DIR\"), \"/x\"));",
            "let d = include_str!(\"../../../../../../../outside.md\");",
            "let e = \"include_str!(\\\"quoted.md\\\")\";",
        ]
        .join("\n");
        assert_eq!(
            includes_of("crates/perfy/src/ui/model.rs", &text),
            [
                "crates/perfy-collector/src/layout.rs",
                "crates/perfy-collector/tests/support/scan.rs",
                "crates/perfy/src/ui/gen.rs",
                "tests/fixtures/t.ptrace",
            ]
        );
    }

    /// Item 341, on the workspace itself: `perfy` reads files of `perfy-collector` and `perfy-agent` reads one
    /// of `perfy-win`, so a change to such a file tests the reader, and a neighbouring file does not.
    #[test]
    fn the_workspace_includes_across_packages_are_found() {
        let repo = crate::repo_root();
        let packages = packages(&repo).expect("packages");
        let (sources, includes) = sources(&repo, &packages);
        let scope = |path: &str| scope_of(&[path.to_owned()], &packages, &sources, &includes);
        let s = scope("crates/perfy-collector/src/agent_gpu.rs");
        assert!(s.packages.contains("perfy") && s.packages.contains("perfy-collector"));
        let s = scope("crates/perfy-win/src/hid.rs");
        assert!(s.packages.contains("perfy-agent") && s.packages.contains("perfy-win"));
        assert!(!s.packages.contains("perfy"), "{:?}", s.packages);
    }

    /// A file named only in a comment line does not make a package its reader.
    #[test]
    fn comment_lines_are_not_reads() {
        let code = code_lines(
            "/// See docs/dev/testing.md.\n    // testing.md too\nlet x = include_str!(\"a.md\");",
        );
        assert!(
            !code.contains("testing.md") && code.contains("a.md"),
            "{code}"
        );
    }

    /// The committed full-tier list parses, and the workspace's packages are found.
    #[test]
    fn the_committed_full_tier_list_and_packages_are_read() {
        let repo = crate::repo_root();
        let text = std::fs::read_to_string(repo.join(FULL_TIER_FILE)).expect("full-tier list");
        assert!(!parse_full_tier(&text).expect("valid").is_empty());
        let found = packages(&repo).expect("packages");
        assert!(
            found
                .iter()
                .any(|p| p.name == "perfy-collector" && p.dir == "crates/perfy-collector/")
        );
        assert!(found.iter().any(|p| p.name == "xtask"));
    }
}
