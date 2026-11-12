//! The release build's MSVC toolset and Windows SDK against `docs/security/tools.md` (TOOLSET-PIN, item 172).
//!
//! Since DEC-186 the executables carry the VC runtime (`libvcruntime`, from the toolset's `lib\x64`) and the
//! custom-action DLL also the UCRT, so a release built on an older or unpatched toolset ships that older runtime
//! without any warning. `cargo xtask msi` therefore refuses a build whose toolset or SDK differs from the versions
//! recorded in `tools.md`; editing that file is the deliberate step that accepts a new toolset.
//!
//! How the versions are found. The build must not be asked about "a" toolset (several can be installed side by
//! side, here Visual Studio 18 Build Tools and two 2022 editions), but about the one it uses. `rustc` picks the
//! linker and the library folders with its own discovery (the Visual Studio setup configuration, then `vswhere`),
//! and `cc` (the bundled SQLite, the shim) uses the same discovery. So the probe asks `rustc` itself: it links a
//! one-line program for the build's target with `/VERBOSE:LIB` and an entry point that does not exist. That link
//! fails on purpose, and rustc then prints the complete linker command and the linker's own output, which names
//! every folder the linker searched. The versions are read from those paths:
//! `...\VC\Tools\MSVC\<toolset>\bin\...\link.exe` (the command), `...\VC\Tools\MSVC\<toolset>\lib\...` and
//! `...\Lib\<sdk>\um\...` or `...\ucrt\...` (the searched folders). Paths are matched, not message texts, so the
//! localised linker messages do not matter. Compared with the alternatives:
//! - `VCToolsVersion` and `VCINSTALLDIR` exist only in a Developer Command Prompt and say nothing about what rustc
//!   picks when they are unset (the normal case);
//! - `vswhere.exe` names Visual Studio instances, not the toolset folder rustc selects within one, and
//!   re-implementing rustc's choice would drift from it;
//! - a toolset folder listing says what is installed, not what is used.
//!
//! The probe trusts nothing beyond the build: it reads no environment variable, registry value or file of a
//! user-writable location as a source of the version, runs the same `rustc` the build runs (`RUSTC`, as cargo
//! honours it, else `rustc` through the pinned `rust-toolchain.toml`), and writes only in `target\msi`. It fails
//! closed: a link that prints no toolset path, paths that name two different toolsets or SDKs, a missing record
//! in `tools.md` or an unparseable version are all refusals.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// The program the probe links. It is never run: the link is made to fail.
const PROBE_SOURCE: &str = "fn main() {}\n";
/// The entry point the probe asks for, which no object defines, so the link fails after the search.
const MISSING_ENTRY: &str = "perfy_toolset_probe_missing_entry";

/// The two versions the linker was seen to use.
#[derive(Debug, PartialEq, Eq)]
pub struct Used {
    pub msvc: String,
    pub sdk: String,
}

/// The versions `tools.md` records (the first word of the version cell of the two rows).
#[derive(Debug, PartialEq, Eq)]
pub struct Recorded {
    pub msvc: String,
    pub sdk: String,
}

/// `parts` of a version: the numeric components, or `None` unless it is dot-separated decimal numbers only.
fn components(version: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = version
        .split('.')
        .map(|p| {
            if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                p.parse().ok()
            } else {
                None
            }
        })
        .collect();
    parts.filter(|p| p.len() >= 2)
}

/// Trailing zero components do not count: the SDK folder is `10.0.26100.0`, the record `10.0.26100`.
fn trimmed(mut v: Vec<u64>) -> Vec<u64> {
    while v.len() > 2 && v.last() == Some(&0) {
        v.pop();
    }
    v
}

/// Compares the version used with the recorded one. `Ok` only when both parse and are equal; otherwise a message
/// that names both versions and says whether the build is older, newer or not comparable.
pub fn compare(what: &str, used: &str, recorded: &str) -> Result<(), String> {
    let (Some(u), Some(r)) = (components(used), components(recorded)) else {
        return Err(format!(
            "the {what} version cannot be compared: the build uses `{used}` and docs/security/tools.md records `{recorded}`"
        ));
    };
    let (u, r) = (trimmed(u), trimmed(r));
    let relation = match u.cmp(&r) {
        std::cmp::Ordering::Equal => return Ok(()),
        std::cmp::Ordering::Less => "older than",
        std::cmp::Ordering::Greater => "newer than",
    };
    Err(format!(
        "the {what} used by the release build is {used}, {relation} the {recorded} recorded in docs/security/tools.md; \
         install the recorded version, or record the new one in tools.md as a deliberate change"
    ))
}

/// The first word of the second cell of the table row named `tool`, e.g. `14.51.36231` from
/// `| MSVC toolset | 14.51.36231 (Visual Studio Build Tools 18); ... |`.
fn recorded_version(tools_md: &str, tool: &str) -> Result<String, String> {
    let mut found = tools_md.lines().filter_map(|line| {
        let mut cells = line.trim().strip_prefix('|')?.split('|');
        (cells.next()?.trim() == tool).then(|| cells.next().unwrap_or("").trim())
    });
    let cell = found
        .next()
        .ok_or_else(|| format!("docs/security/tools.md has no `{tool}` row"))?;
    if found.next().is_some() {
        return Err(format!("docs/security/tools.md has several `{tool}` rows"));
    }
    match cell.split_whitespace().next() {
        Some(word) => Ok(word.to_owned()),
        None => Err(format!(
            "the `{tool}` row of docs/security/tools.md has no version"
        )),
    }
}

/// Reads the two rows of `tools.md`.
pub fn parse_recorded(tools_md: &str) -> Result<Recorded, String> {
    Ok(Recorded {
        msvc: recorded_version(tools_md, "MSVC toolset")?,
        sdk: recorded_version(tools_md, "Windows SDK")?,
    })
}

/// The path segment that follows `marker` (matched without regard to case, on `\` or `/`), for every occurrence
/// of `marker` in `text`; `accept` filters the candidates (the segment, then the rest of the path).
fn segments_after(
    text: &str,
    marker: &str,
    accept: impl Fn(&str, &str) -> bool,
) -> BTreeSet<String> {
    // ASCII lower-casing keeps byte offsets, so indices found in `lower` are valid in `text`.
    let lower = text.to_ascii_lowercase();
    let mut out = BTreeSet::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(marker) {
        let start = from + at + marker.len();
        from = start;
        let rest = &text[start..];
        let end = rest.find(['\\', '/']).unwrap_or(rest.len());
        let (segment, after) = rest.split_at(end);
        if !segment.is_empty() && accept(segment, after) {
            out.insert(segment.to_owned());
        }
    }
    out
}

/// The one version in `set`; an error naming the candidates when there are none or several.
fn single(set: BTreeSet<String>, what: &str) -> Result<String, String> {
    let mut it = set.iter();
    match (it.next(), it.next()) {
        (Some(v), None) => Ok(v.clone()),
        (None, _) => Err(format!(
            "the build probe shows no {what} path, so its version cannot be determined"
        )),
        _ => Err(format!(
            "the build probe shows several {what} versions ({}), so the one used cannot be determined",
            set.iter().cloned().collect::<Vec<_>>().join(", ")
        )),
    }
}

/// The toolset and SDK versions named by the paths in the output of the failed probe link. rustc prints the
/// command with doubled backslashes (`C:\\Program Files...`); they are folded first. The toolset is taken from
/// `\VC\Tools\MSVC\<version>\`, the SDK from `\Lib\<version>\um\` or `\ucrt\` (a `10.` version).
pub fn parse_used(output: &str) -> Result<Used, String> {
    let text = output.replace("\\\\", "\\");
    let msvc = segments_after(&text, "\\vc\\tools\\msvc\\", |seg, _| {
        components(seg).is_some()
    });
    let sdk = segments_after(&text, "\\lib\\", |seg, after| {
        let a = after.to_ascii_lowercase();
        seg.starts_with("10.")
            && components(seg).is_some()
            && (a.starts_with("\\um\\") || a.starts_with("\\ucrt\\"))
    });
    Ok(Used {
        msvc: single(msvc, "MSVC toolset")?,
        sdk: single(sdk, "Windows SDK")?,
    })
}

/// The probe: links a trivial program for the build's target and returns rustc's output, which holds the linker
/// command and the searched folders. Run from the repository so that `rust-toolchain.toml` applies and the
/// target is the one of `.cargo/config.toml`.
fn probe(repo: &Path, scratch: &Path) -> Result<String, String> {
    let _ = std::fs::remove_dir_all(scratch);
    std::fs::create_dir_all(scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let source = scratch.join("probe.rs");
    std::fs::write(&source, PROBE_SOURCE).map_err(|e| format!("{}: {e}", source.display()))?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let out = Command::new(&rustc)
        .current_dir(repo)
        .args([
            "--target",
            crate::inventory::TARGET,
            "--crate-type",
            "bin",
            "--out-dir",
        ])
        .arg(scratch)
        .args(["-C", "link-arg=/VERBOSE:LIB", "-C"])
        .arg(format!("link-arg=/ENTRY:{MISSING_ENTRY}"))
        .arg(&source)
        .output()
        .map_err(|e| format!("cannot run rustc to find the MSVC toolset: {e}"))?;
    Ok(format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// Refuses a release build whose toolset or SDK is not the recorded one. `tools_md` is the text of
/// `docs/security/tools.md`, `probe_output` the output of the failed probe link.
pub fn check_text(tools_md: &str, probe_output: &str) -> Result<Used, String> {
    let recorded = parse_recorded(tools_md)?;
    let used = parse_used(probe_output)?;
    let mut problems = Vec::new();
    for (what, u, r) in [
        ("MSVC toolset", &used.msvc, &recorded.msvc),
        ("Windows SDK", &used.sdk, &recorded.sdk),
    ] {
        if let Err(e) = compare(what, u, r) {
            problems.push(e);
        }
    }
    if problems.is_empty() {
        Ok(used)
    } else {
        Err(problems.join("\n"))
    }
}

/// The check of step 1 of `cargo xtask msi`: runs the probe and compares. Returns the versions used.
pub fn verify(repo: &Path) -> Result<Used, String> {
    let path = repo.join("docs").join("security").join("tools.md");
    let tools_md =
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let scratch = repo.join("target").join("msi").join("toolset-probe");
    let output = probe(repo, &scratch)?;
    let result = check_text(&tools_md, &output);
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOOLS: &str = "\
| Tool | Version | Source |
|---|---|---|
| Rust toolchain | 1.99.0 | rustup |
| MSVC toolset | 14.51.36231 (Visual Studio Build Tools 18); cl.exe 19.51.36257 | Visual Studio installer |
| Windows SDK | 10.0.26100 | Visual Studio installer |
";

    const VS18: &str =
        r"C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\VC\Tools\MSVC";
    const SDK: &str = r"C:\Program Files (x86)\Windows Kits\10\lib";

    /// A failed link as rustc prints it: the command with doubled backslashes, then the linker's searched folders.
    fn output(msvc_dir: &str, toolset: &str, sdk: &str) -> String {
        let command =
            format!(r#"  = note: "{msvc_dir}\{toolset}\bin\HostX64\x64\link.exe" "/NOLOGO" "x.o""#)
                .replace('\\', "\\\\");
        format!(
            "error: linking with `link.exe` failed\n{command}\n  = note: LINK : error LNK2001\n      \
             Searching {msvc_dir}\\{toolset}\\lib\\x64\\\n      Searching {SDK}\\{sdk}\\um\\x64\\\n      \
             Searching {SDK}\\{sdk}\\ucrt\\x64\\\n      Searching C:\\Users\\u\\.rustup\\toolchains\\lib\\\n"
        )
    }

    #[test]
    fn the_recorded_versions_are_the_first_word_of_their_rows() {
        let r = parse_recorded(TOOLS).unwrap();
        assert_eq!(r.msvc, "14.51.36231");
        assert_eq!(r.sdk, "10.0.26100");
    }

    #[test]
    fn a_missing_duplicate_or_empty_row_is_refused() {
        let no_sdk = TOOLS.replace("| Windows SDK |", "| Something else |");
        assert!(parse_recorded(&no_sdk).unwrap_err().contains("Windows SDK"));
        let twice = format!("{TOOLS}| MSVC toolset | 14.50.1 | x |\n");
        assert!(parse_recorded(&twice).unwrap_err().contains("several"));
        let empty = TOOLS.replace("| 10.0.26100 |", "|  |");
        assert!(parse_recorded(&empty).unwrap_err().contains("no version"));
    }

    #[test]
    fn the_toolset_and_sdk_are_read_from_the_paths_the_linker_used() {
        let used = parse_used(&output(VS18, "14.51.36231", "10.0.26100.0")).unwrap();
        assert_eq!(used.msvc, "14.51.36231");
        assert_eq!(used.sdk, "10.0.26100.0");
    }

    #[test]
    fn a_matching_toolset_passes_and_the_sdk_folder_may_carry_a_trailing_zero() {
        assert!(check_text(TOOLS, &output(VS18, "14.51.36231", "10.0.26100.0")).is_ok());
        assert!(compare("Windows SDK", "10.0.26100", "10.0.26100.0").is_ok());
    }

    #[test]
    fn an_older_or_newer_toolset_is_refused_with_both_versions() {
        for (used, relation) in [
            ("14.44.35207", "older"),
            ("14.51.36300", "newer"),
            ("14.52.1", "newer"),
        ] {
            let e = check_text(TOOLS, &output(VS18, used, "10.0.26100.0")).unwrap_err();
            assert!(e.contains(used) && e.contains("14.51.36231"), "{e}");
            assert!(e.contains(relation), "{e}");
        }
    }

    #[test]
    fn another_sdk_is_refused_with_both_versions() {
        let e = check_text(TOOLS, &output(VS18, "14.51.36231", "10.0.22621.0")).unwrap_err();
        assert!(
            e.contains("10.0.22621.0") && e.contains("10.0.26100"),
            "{e}"
        );
        assert!(e.contains("older"), "{e}");
    }

    #[test]
    fn both_mismatches_are_reported_together() {
        let e = check_text(TOOLS, &output(VS18, "14.44.35207", "10.0.22621.0")).unwrap_err();
        assert!(
            e.contains("MSVC toolset") && e.contains("Windows SDK"),
            "{e}"
        );
    }

    #[test]
    fn an_unparseable_version_is_refused_with_both_versions() {
        let e = compare("MSVC toolset", "14.51.x", "14.51.36231").unwrap_err();
        assert!(e.contains("14.51.x") && e.contains("14.51.36231"), "{e}");
        let bad_record = TOOLS.replace("14.51.36231", "latest");
        let e = check_text(&bad_record, &output(VS18, "14.51.36231", "10.0.26100.0")).unwrap_err();
        assert!(e.contains("latest") && e.contains("14.51.36231"), "{e}");
        for v in ["", "14", "14..1", "14.51.-1", "+14.51"] {
            assert!(compare("MSVC toolset", v, "14.51.36231").is_err(), "{v:?}");
        }
    }

    #[test]
    fn output_without_a_toolset_path_fails_closed() {
        for text in [
            "",
            "error: could not find link.exe",
            r"Searching C:\Windows\System32\",
        ] {
            let e = parse_used(text).unwrap_err();
            assert!(e.contains("MSVC toolset"), "{e}");
        }
        // A toolset but no SDK folder.
        let only_toolset = format!("Searching {VS18}\\14.51.36231\\lib\\x64\\\n");
        assert!(
            parse_used(&only_toolset)
                .unwrap_err()
                .contains("Windows SDK")
        );
    }

    #[test]
    fn several_toolsets_in_the_output_are_refused_instead_of_guessed() {
        let mixed = format!(
            "{}{}",
            output(VS18, "14.51.36231", "10.0.26100.0"),
            output(
                r"C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC",
                "14.44.35207",
                "10.0.26100.0"
            )
        );
        let e = parse_used(&mixed).unwrap_err();
        assert!(
            e.contains("14.44.35207") && e.contains("14.51.36231"),
            "{e}"
        );
    }

    #[test]
    fn the_committed_tools_file_records_both_versions_in_a_parseable_form() {
        let path = crate::repo_root().join("docs/security/tools.md");
        let r = parse_recorded(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(
            components(&r.msvc).is_some() && components(&r.sdk).is_some(),
            "{r:?}"
        );
    }

    #[test]
    fn the_real_probe_names_one_toolset_and_one_sdk() {
        let repo = crate::repo_root();
        let scratch = repo
            .join("target")
            .join("msi")
            .join(format!("toolset-probe-test-{}", std::process::id()));
        let output = probe(&repo, &scratch).unwrap();
        let _ = std::fs::remove_dir_all(&scratch);
        let used = parse_used(&output).unwrap();
        assert!(
            components(&used.msvc).is_some() && components(&used.sdk).is_some(),
            "{used:?}"
        );
    }

    #[test]
    fn the_match_ignores_case_and_localised_text_and_other_folders_named_lib() {
        let text = "Recherche de C:\\PROGRAM FILES (X86)\\MICROSOFT VISUAL STUDIO\\18\\BUILDTOOLS\\vc\\tools\\msvc\\14.51.36231\\LIB\\X64\\\n\
                    Recherche de C:\\Program Files (x86)\\Windows Kits\\10\\Lib\\10.0.26100.0\\UM\\x64\\\n\
                    C:\\Users\\u\\.rustup\\toolchains\\1.99.0\\lib\\rustlib\\x\\lib\\\n";
        let used = parse_used(text).unwrap();
        assert_eq!(
            (used.msvc.as_str(), used.sdk.as_str()),
            ("14.51.36231", "10.0.26100.0")
        );
    }
}
