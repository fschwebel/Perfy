//! The lint record that binds a built package to its audit (D-F01, C1-F05). `cargo xtask msi` writes
//! `target\msi\<package>.lint.json` after the lint passed: the package's name and SHA-256 (read before and after the
//! lint, and equal), the commit and whether the build inputs were clean (both read before the build and again after
//! the lint, and equal: R475-F1), the changelog status, the lint result (`ok`, or `blessed` when the golden was
//! rewritten), the golden's SHA-256, the broker's build features (`rmsdk` or `none`, M4b.7), the bundled PresentMon
//! release and SHA-256 (M8), the bundled PawnIO module release (M9) and the SHA-256 of every payload file.
//! `cargo xtask stage`
//! accepts a `.msi` payload only when such a record exists for that exact file, from the current commit, with a
//! clean tree, `lint: ok`, the rmsdk broker and the pinned PresentMon. Builds are not reproducible, so the record is the only
//! link between the audited build and the staged file.
//!
//! The record is a flat JSON object of string values, written and read only here (std only, no escapes:
//! every value is checked to be printable ASCII without `"` or `\`).

use std::path::{Path, PathBuf};

/// The paths whose changes affect the package; a build with any of them modified is recorded as dirty: the sources
/// and the build tools (`crates`, `xtask`, `installer` with its golden tables and third-party texts, the Cargo and
/// toolchain files) and, since R475-F1, what the build compiles in or binds from outside them: `assets` (the fonts and
/// the window icon compiled into `perfy.exe`, the icon resource linked into `perfy.exe` and `perfy-agent.exe`,
/// `perfy.ico` bound into the package), `CHANGELOG.md` (About), `LICENSE` (the licence page) and
/// `THIRD-PARTY-NOTICES.txt` (About and the install folder, item 713). The test
/// `every_file_the_package_is_built_from_is_a_build_input` scans the sources for such inputs.
pub const BUILD_INPUTS: [&str; 11] = [
    "crates",
    "xtask",
    "installer",
    "assets",
    "Cargo.toml",
    "Cargo.lock",
    ".cargo",
    "rust-toolchain.toml",
    "CHANGELOG.md",
    "LICENSE",
    crate::notices::FILE,
];

/// Whether the repository-relative `path` (`/` or `\` separated) is one of [`BUILD_INPUTS`] or inside one (the tests'
/// statement of what the list covers).
#[cfg(test)]
pub fn covers(path: &str) -> bool {
    let first = path
        .trim_start_matches(['/', '\\'])
        .split(['/', '\\'])
        .next()
        .unwrap_or_default();
    BUILD_INPUTS.contains(&first)
}

/// The commit and the state of the build inputs, read before the build and again when the record is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub commit: String,
    pub tree: &'static str,
}

impl Provenance {
    pub fn read(repo: &Path) -> Result<Provenance, String> {
        Ok(Provenance {
            commit: head(repo)?,
            tree: tree_state(repo)?,
        })
    }
}

/// Why no lint record may be written for a build (empty: it may). R475-F1: the record's commit and tree state were
/// read only after the build, so a commit made by another session during the build (or a change of the build
/// inputs) gave a record of `commit: <new>`, `tree: clean` for a package built from neither; `stamped` is the short
/// commit stamped into the binaries, which must be the start's.
pub fn provenance_problems(before: &Provenance, after: &Provenance, stamped: &str) -> Vec<String> {
    let mut out = Vec::new();
    if before.commit != after.commit {
        out.push(format!(
            "HEAD moved during the build, from {} to {}",
            before.commit, after.commit
        ));
    }
    if before.tree != after.tree {
        out.push(format!(
            "the build inputs were {} at the start and are {} now",
            before.tree, after.tree
        ));
    }
    if stamped.is_empty() || !before.commit.starts_with(stamped) {
        out.push(format!(
            "the binaries are stamped with commit {stamped:?}, not with {}",
            before.commit
        ));
    }
    out
}

/// `target\msi\<file name>.lint.json`.
pub fn path_for(repo: &Path, package_file_name: &str) -> PathBuf {
    repo.join("target")
        .join("msi")
        .join(format!("{package_file_name}.lint.json"))
}

fn plain(value: &str) -> bool {
    value
        .bytes()
        .all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\')
}

/// Renders the record; refuses a key or value that would need escaping.
pub fn render(pairs: &[(String, String)]) -> Result<String, String> {
    let mut out = String::from("{\n");
    for (i, (k, v)) in pairs.iter().enumerate() {
        if !plain(k) || !plain(v) || k.is_empty() {
            return Err(format!(
                "record field {k:?} cannot be written without escapes"
            ));
        }
        let comma = if i + 1 < pairs.len() { "," } else { "" };
        out.push_str(&format!("  \"{k}\": \"{v}\"{comma}\n"));
    }
    out.push_str("}\n");
    Ok(out)
}

/// Parses a record written by [`render`]; anything else is an error.
pub fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first() != Some(&"{") || lines.last() != Some(&"}") {
        return Err("not a lint record".into());
    }
    let body = &lines[1..lines.len() - 1];
    let mut pairs = Vec::new();
    for (i, line) in body.iter().enumerate() {
        let last = i + 1 == body.len();
        let line = if last {
            *line
        } else {
            line.strip_suffix(',')
                .ok_or("a record line lacks its comma")?
        };
        let inner = line
            .strip_prefix("  \"")
            .and_then(|l| l.strip_suffix('"'))
            .ok_or_else(|| format!("malformed record line {line:?}"))?;
        let (k, v) = inner
            .split_once("\": \"")
            .ok_or_else(|| format!("malformed record line {line:?}"))?;
        if k.is_empty()
            || !plain(k)
            || !plain(v)
            || pairs.iter().any(|(p, _): &(String, String)| p == k)
        {
            return Err(format!("malformed or repeated record field {k:?}"));
        }
        pairs.push((k.to_owned(), v.to_owned()));
    }
    Ok(pairs)
}

fn get<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map_or("", |(_, v)| v.as_str())
}

/// Why `cargo xtask stage` refuses a `.msi` payload (empty: accepted). `record` is the record's text, if any;
/// `sha256` the payload's actual SHA-256 (upper case); `head` the current commit.
pub fn stage_problems(record: Option<&str>, sha256: &str, head: &str) -> Vec<String> {
    let Some(text) = record else {
        return vec![
            "no lint record: build and lint this package with `cargo xtask msi` at the current commit".into(),
        ];
    };
    let pairs = match parse(text) {
        Ok(p) => p,
        Err(e) => return vec![format!("unreadable lint record: {e}")],
    };
    let mut out = Vec::new();
    if !get(&pairs, "sha256").eq_ignore_ascii_case(sha256) {
        out.push(format!(
            "the lint record is for SHA-256 {}, not for this file ({sha256})",
            get(&pairs, "sha256")
        ));
    }
    if get(&pairs, "lint") != "ok" {
        out.push(format!(
            "the lint result is {:?}, not \"ok\" (a blessed build is not an audited one)",
            get(&pairs, "lint")
        ));
    }
    if get(&pairs, "commit") != head {
        out.push(format!(
            "the package was built at commit {:?}, not at the current commit {head}",
            get(&pairs, "commit")
        ));
    }
    if get(&pairs, "tree") != "clean" {
        out.push("the package was built from modified build inputs".into());
    }
    // M4b.7: a package whose broker lacks the Ryzen Master shim would install a broker that reports
    // BuiltWithoutFeature; records written before M4b.7 have no such field.
    if get(&pairs, "broker_features") != "rmsdk" {
        out.push(format!(
            "the package's broker was not built with feature rmsdk (broker_features {:?})",
            get(&pairs, "broker_features")
        ));
    }
    // M8: the FrameTiming feature carries exactly the pinned PresentMon (checked by `cargo xtask msi` against the
    // pin before packaging and by the lint on the packed bytes); records written before M8 have no such field.
    let presentmon = format!(
        "{} {}",
        crate::presentmon::RELEASE,
        crate::presentmon::SHA256
    );
    if get(&pairs, "presentmon") != presentmon
        || !get(&pairs, &format!("payload {}", crate::presentmon::FILE_NAME))
            .eq_ignore_ascii_case(crate::presentmon::SHA256)
    {
        out.push(format!(
            "the package does not carry the pinned PresentMon {presentmon} (presentmon {:?})",
            get(&pairs, "presentmon")
        ));
    }
    out
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = crate::gitcmd::git(repo)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {} failed", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The current commit.
pub fn head(repo: &Path) -> Result<String, String> {
    git(repo, &["rev-parse", "HEAD"])
}

/// `clean` or `dirty` for [`BUILD_INPUTS`] (untracked files included).
pub fn tree_state(repo: &Path) -> Result<&'static str, String> {
    let mut args = vec!["status", "--porcelain", "--"];
    args.extend(BUILD_INPUTS);
    Ok(if git(repo, &args)?.is_empty() {
        "clean"
    } else {
        "dirty"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "6F54A50E870498AEDE2AECF373A6D79FD18F6E46F6B381E5A32879B80C0D8B43";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// The record's key of the pinned PresentMon payload.
    fn payload_key() -> String {
        format!("payload {}", crate::presentmon::FILE_NAME)
    }

    /// A record of a package carrying the pinned PresentMon (taken from the pin, so a pin change needs no edit here).
    fn record(changes: &[(&str, &str)]) -> String {
        let presentmon = format!(
            "{} {}",
            crate::presentmon::RELEASE,
            crate::presentmon::SHA256
        );
        let payload = crate::presentmon::SHA256.to_ascii_uppercase();
        let payload_key = payload_key();
        let mut pairs: Vec<(String, String)> = [
            ("package", "perfy-0.1.84-x64.msi"),
            ("sha256", SHA),
            ("commit", HEAD),
            ("tree", "clean"),
            ("lint", "ok"),
            ("broker_features", "rmsdk"),
            ("presentmon", presentmon.as_str()),
            (payload_key.as_str(), payload.as_str()),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        for (k, v) in changes {
            pairs.iter_mut().find(|(p, _)| p == k).unwrap().1 = (*v).to_owned();
        }
        render(&pairs).unwrap()
    }

    #[test]
    fn records_round_trip_and_refuse_escapes() {
        let pairs = vec![
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), "x y".to_owned()),
        ];
        assert_eq!(parse(&render(&pairs).unwrap()).unwrap(), pairs);
        assert!(render(&[("a".to_owned(), "q\"".to_owned())]).is_err());
        assert!(render(&[("a".to_owned(), "C:\\x".to_owned())]).is_err());
        assert!(
            parse("{\n  \"a\": \"1\"\n  \"b\": \"2\"\n}").is_err(),
            "missing comma"
        );
        assert!(
            parse("{\n  \"a\": \"1\",\n  \"a\": \"2\"\n}").is_err(),
            "repeated key"
        );
        assert!(parse("not json").is_err());
    }

    /// Regression (D-F01, C1-F05, BC-73): stage accepts a `.msi` only with a record of that exact file, linted
    /// (not blessed), from the current commit and a clean tree.
    #[test]
    fn stage_accepts_only_a_package_linted_at_this_commit() {
        assert!(stage_problems(Some(&record(&[])), SHA, HEAD).is_empty());
        assert!(stage_problems(Some(&record(&[])), &SHA.to_ascii_lowercase(), HEAD).is_empty());
        for (what, rec, sha, head) in [
            ("no record", None, SHA, HEAD),
            ("unreadable", Some("{}x".to_owned()), SHA, HEAD),
            (
                "other file",
                Some(record(&[])),
                &"A".repeat(64) as &str,
                HEAD,
            ),
            ("blessed", Some(record(&[("lint", "blessed")])), SHA, HEAD),
            ("other commit", Some(record(&[])), SHA, "fedcba"),
            ("dirty", Some(record(&[("tree", "dirty")])), SHA, HEAD),
            (
                "broker without rmsdk",
                Some(record(&[("broker_features", "")])),
                SHA,
                HEAD,
            ),
            (
                "no PresentMon (record before M8)",
                Some(record(&[("presentmon", "")])),
                SHA,
                HEAD,
            ),
            (
                "another PresentMon",
                Some(record(&[(
                    payload_key().as_str(),
                    "0000000000000000000000000000000000000000000000000000000000000000",
                )])),
                SHA,
                HEAD,
            ),
            (
                "the previous PresentMon 2.5.1 (item 357)",
                Some(record(&[(
                    "presentmon",
                    "2.5.1 9bec3083069f58f911e6a512f4806db51a27bd096103087bc1d05ef54c80a191",
                )])),
                SHA,
                HEAD,
            ),
        ] {
            assert!(
                !stage_problems(rec.as_deref(), sha, head).is_empty(),
                "{what} was accepted"
            );
        }
    }

    fn provenance(commit: &str, tree: &'static str) -> Provenance {
        Provenance {
            commit: commit.to_owned(),
            tree,
        }
    }

    /// Regression (R475-F1): a record is written only when the commit and the tree state at the end are the start's
    /// and the binaries carry the start's commit; a commit made during the build, a tree that became clean (the
    /// changes committed or reverted) or dirty, or another stamp refuses it.
    #[test]
    fn the_record_needs_the_starts_commit_and_tree_state() {
        let start = provenance(HEAD, "clean");
        assert!(provenance_problems(&start, &start, &HEAD[..7]).is_empty());
        let dirty = provenance(HEAD, "dirty");
        assert!(provenance_problems(&dirty, &dirty, &HEAD[..7]).is_empty());
        let other = "fedcba9876543210fedcba9876543210fedcba98";
        for (what, before, after, stamped) in [
            (
                "a commit during the build",
                &dirty,
                provenance(other, "clean"),
                &HEAD[..7],
            ),
            (
                "a commit, tree clean throughout",
                &start,
                provenance(other, "clean"),
                &HEAD[..7],
            ),
            (
                "changes reverted during the build",
                &dirty,
                provenance(HEAD, "clean"),
                &HEAD[..7],
            ),
            (
                "a change during the build",
                &start,
                provenance(HEAD, "dirty"),
                &HEAD[..7],
            ),
            (
                "another stamp",
                &start,
                provenance(HEAD, "clean"),
                &other[..7],
            ),
            ("no stamp", &start, provenance(HEAD, "clean"), ""),
        ] {
            assert!(
                !provenance_problems(before, &after, stamped).is_empty(),
                "{what} was accepted"
            );
        }
    }

    #[test]
    fn the_inputs_cover_their_folders_and_files_only() {
        for path in [
            "assets/fonts/Inter-Regular.subset.ttf",
            r"assets\icon\perfy.ico",
            "CHANGELOG.md",
            "LICENSE",
            "THIRD-PARTY-NOTICES.txt",
            "crates/perfy/src/main.rs",
            "installer/third-party/PresentMon-LICENSE.txt",
            ".cargo/config.toml",
        ] {
            assert!(covers(path), "{path}");
        }
        for path in [
            "docs/install.md",
            "README.md",
            "LICENSE.txt",
            "assets2/x",
            "scripts/admin/PerfyAdmin.psm1",
        ] {
            assert!(!covers(path), "{path}");
        }
    }

    /// `source` without its column-0 `#[cfg(test)]` items (a test module up to its closing brace, a `mod x;`, or any
    /// other item up to its `;` or closing brace). Indented test items stay: an input they name is then counted, never
    /// missed.
    fn without_test_items(source: &str) -> String {
        let lines: Vec<&str> = source.lines().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < lines.len() {
            if lines[i].trim_end() != "#[cfg(test)]" {
                out.push_str(lines[i]);
                out.push('\n');
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < lines.len() && lines[j].starts_with("#[") {
                j += 1;
            }
            let item = lines.get(j).map_or("", |l| l.trim_end());
            i = if item.ends_with(';') {
                j + 1
            } else {
                (j..lines.len())
                    .find(|&k| lines[k].trim_end() == "}" || lines[k].trim_end() == "};")
                    .map_or(lines.len(), |k| k + 1)
            };
        }
        out
    }

    /// The literal paths of `include_str!` and `include_bytes!` in `code`.
    fn included_paths(code: &str) -> Vec<String> {
        let mut out = Vec::new();
        for macro_name in ["include_str!(", "include_bytes!("] {
            let mut rest = code;
            while let Some(at) = rest.find(macro_name) {
                rest = &rest[at + macro_name.len()..];
                let arg = rest.trim_start();
                if let Some(lit) = arg.strip_prefix('"')
                    && let Some(end) = lit.find('"')
                {
                    out.push(lit[..end].to_owned());
                }
            }
        }
        out
    }

    /// `relative` resolved against `dir`, as a repository-relative path with `/` (`None`: outside the repository).
    fn repo_relative(repo: &Path, dir: &Path, relative: &str) -> Option<String> {
        let mut parts: Vec<String> = dir
            .strip_prefix(repo)
            .ok()?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        for part in relative.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                p => parts.push(p.to_owned()),
            }
        }
        Some(parts.join("/"))
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read_dir").flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" && name != "target" {
                    rust_files(&path, out);
                }
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
                out.push(path);
            }
        }
    }

    /// Regression (R475-F1): every file the crates compile in (`include_str!`, `include_bytes!` outside test items),
    /// every file a build script reads (`rerun-if-changed`, a `../` path) and every file `cargo xtask msi` binds from
    /// outside the release folder is inside [`BUILD_INPUTS`], so a change to it makes the record dirty. Before, the
    /// fonts, the icons, `CHANGELOG.md` and `LICENSE` were outside the list.
    #[test]
    fn every_file_the_package_is_built_from_is_a_build_input() {
        let repo = crate::repo_root();
        let mut files = Vec::new();
        rust_files(&repo.join("crates"), &mut files);
        let mut checked = 0;
        let mut outside = Vec::new();
        for file in &files {
            let source = std::fs::read_to_string(file).expect("read");
            let dir = file.parent().expect("parent");
            let mut paths: Vec<String> = included_paths(&without_test_items(&source));
            if file.file_name().is_some_and(|n| n == "build.rs") {
                for line in source.lines() {
                    if let Some(p) = line.split("rerun-if-changed=").nth(1)
                        && !p.contains('{')
                    {
                        paths.push(p.trim_end_matches(['"', ')', ';']).to_owned());
                    }
                    for quoted in line.split('"').skip(1).step_by(2) {
                        if quoted.starts_with("../") {
                            paths.push(quoted.to_owned());
                        }
                    }
                }
            }
            for p in paths {
                match repo_relative(&repo, dir, &p) {
                    Some(r) if covers(&r) => checked += 1,
                    other => outside.push(format!("{}: {p} ({other:?})", file.display())),
                }
            }
        }
        for bound in [
            "assets/icon/perfy.ico".to_owned(),
            crate::presentmon::LICENCE_PATH.to_owned(),
        ] {
            if covers(&bound) {
                checked += 1;
            } else {
                outside.push(format!("bound by cargo xtask msi: {bound}"));
            }
        }
        assert!(
            outside.is_empty(),
            "outside BUILD_INPUTS:\n{}",
            outside.join("\n")
        );
        assert!(
            checked >= 10,
            "only {checked} inputs found: the scan missed them"
        );
    }

    /// Regression (R475-F1): an untracked file under `assets\` or a changed `CHANGELOG.md` makes the build inputs
    /// dirty (they were outside the pathspec), a changed document does not.
    #[test]
    fn a_change_to_an_asset_or_the_changelog_makes_the_tree_dirty() {
        let dir = std::env::temp_dir().join(format!("perfy-msirecord-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).expect("create");
        std::fs::create_dir_all(dir.join("docs")).expect("create");
        let git = |args: &[&str]| {
            let out = crate::gitcmd::git(&dir)
                .args([
                    "-c",
                    "user.name=Record Test",
                    "-c",
                    "user.email=record-test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=",
                ])
                .args(args)
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
        };
        for (name, text) in [
            ("assets/icon.txt", "1"),
            ("CHANGELOG.md", "1"),
            ("docs/a.md", "1"),
        ] {
            std::fs::write(dir.join(name), text).expect("write");
        }
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "c0"]);
        assert_eq!(tree_state(&dir).unwrap(), "clean");
        std::fs::write(dir.join("docs/a.md"), "2").expect("write");
        assert_eq!(tree_state(&dir).unwrap(), "clean", "a document");
        std::fs::write(dir.join("assets/new.ttf"), "x").expect("write");
        assert_eq!(tree_state(&dir).unwrap(), "dirty", "an untracked asset");
        std::fs::remove_file(dir.join("assets/new.ttf")).expect("remove");
        std::fs::write(dir.join("CHANGELOG.md"), "2").expect("write");
        assert_eq!(tree_state(&dir).unwrap(), "dirty", "the changelog");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
