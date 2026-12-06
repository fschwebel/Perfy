//! The pass record of the gate's PowerShell step (#213 GATE-SPEED): the step is skipped when nothing it reads
//! changed since a run that passed.
//!
//! The key is the SHA-256 of every input of the step: each `.ps1`, `.psm1` and `.psd1` file and every other file
//! under `scripts/`, tracked or new and not ignored (R477-F3; paths and working-tree contents, as the step reads
//! them), the repository files a script names by a path (the behaviour tests read Rust sources and installer
//! files: [`named_paths`]),
//! the versions of both shells, every installed PSScriptAnalyzer (version and folder), the Windows version, and
//! the source of the step and of this module. A passing run writes the key to `xtask-check-powershell.pass` in the
//! target directory; a failing run removes it. Any doubt (a tool that does not answer, a file that cannot be read)
//! means no key, and the step runs.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The source of the step and of this module: a change to either changes the key.
const CODE: [&str; 2] = [include_str!("powershell.rs"), include_str!("pscache.rs")];

/// The pass record, in the target directory (one gate at a time per target directory: `checklock`).
const RECORD: &str = "xtask-check-powershell.pass";

/// Prints the versions of PowerShell 7, of every installed PSScriptAnalyzer and of Windows; fails without
/// PSScriptAnalyzer.
const PWSH_VERSIONS: &str = r#"
$ErrorActionPreference = 'Stop'
$m = @(Get-Module -ListAvailable -Name PSScriptAnalyzer | Sort-Object -Property Version, ModuleBase)
if ($m.Count -eq 0) { exit 1 }
'pwsh ' + $PSVersionTable.PSVersion.ToString()
foreach ($x in $m) { 'PSScriptAnalyzer ' + $x.Version.ToString() + ' ' + $x.ModuleBase }
'windows ' + [Environment]::OSVersion.Version.ToString()
"#;

/// Prints the version of Windows PowerShell 5.1.
const POWERSHELL_VERSIONS: &str = r#"
$ErrorActionPreference = 'Stop'
'powershell ' + $PSVersionTable.PSVersion.ToString() + ' ' + $PSVersionTable.BuildVersion.ToString()
"#;

/// The SHA-256 (hexadecimal) of the step's inputs: `code`, `tools` (the shells' and the analyzer's versions) and
/// `files` (path and content). Equal inputs give equal keys whatever the order of `files`; each part is framed by
/// its length, so that no two different inputs give the same byte stream.
pub fn key(code: &[&str], tools: &str, files: &[(String, Vec<u8>)]) -> String {
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut stream = Vec::new();
    let mut part = |tag: &str, bytes: &[u8]| {
        stream.extend_from_slice(tag.as_bytes());
        stream.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        stream.extend_from_slice(bytes);
    };
    part("format", b"1");
    for c in code {
        part("code", c.as_bytes());
    }
    part("tools", tools.as_bytes());
    for (path, content) in sorted {
        part("path", path.as_bytes());
        part("content", content);
    }
    crate::sha256::hex(&crate::sha256::sha256(&stream))
}

/// Resolves `literal` (a quoted string of a script) against `base` (a folder, `/`-separated, empty for the
/// repository root): `\` and `/` separate, `.` is skipped, `..` goes up. `None` when it leaves the repository.
fn resolve(base: &str, literal: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for segment in literal.split(['\\', '/']) {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// Whether `c` can be part of a repository path as the scripts write them.
fn path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '\\' | '/')
}

/// Adds to `out` the listed file `candidate` names, or, when `folder` is set, every listed file under the folder it
/// names.
fn add_matches(
    candidate: &str,
    folder: bool,
    tracked: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    if candidate.is_empty() {
        return;
    }
    if tracked.contains(candidate) {
        out.insert(candidate.to_owned());
    } else if folder {
        let prefix = format!("{candidate}/");
        out.extend(
            tracked
                .range(prefix.clone()..)
                .take_while(|p| p.starts_with(&prefix))
                .cloned(),
        );
    }
}

/// The listed files (`tracked`: the files of the working tree) a script at `script` names by a path. Every run of
/// path characters is tried as a file: resolved against the script's folder, and from the repository root at each
/// of its separators (the tests reach the root as `$PSScriptRoot\..\..\..` or `$repo`, so `"$repo\crates\x.rs"`
/// names `crates/x.rs`). A quoted string that is a path with a separator is also tried as a folder, bringing every
/// listed file under it. Over-inclusion only costs cache hits and runs of the step; a missed file would let a stale
/// pass stand, or a change skip the step (R477-F2).
pub fn named_paths(script: &str, text: &str, tracked: &BTreeSet<String>) -> BTreeSet<String> {
    let folder = script.rsplit_once('/').map_or("", |(f, _)| f);
    let mut out = BTreeSet::new();
    for line in text.lines() {
        for token in line.split(|c: char| !path_char(c)).filter(|t| t.len() > 1) {
            if let Some(p) = resolve(folder, token) {
                add_matches(&p, false, tracked, &mut out);
            }
            let mut rest = token.trim_start_matches(['.', '\\', '/']);
            loop {
                if let Some(p) = resolve("", rest) {
                    add_matches(&p, false, tracked, &mut out);
                }
                match rest.find(['\\', '/']) {
                    Some(i) => rest = &rest[i + 1..],
                    None => break,
                }
            }
        }
        for literal in line.split(['\'', '"']) {
            let literal = literal.trim();
            if !literal.contains(['\\', '/']) || !literal.chars().all(path_char) {
                continue;
            }
            if let Some(p) = resolve(folder, literal) {
                add_matches(&p, true, tracked, &mut out);
            }
            if let Some(p) = resolve("", literal.trim_start_matches(['.', '\\', '/'])) {
                add_matches(&p, true, tracked, &mut out);
            }
        }
    }
    out
}

/// The files of the working tree that git lists, `/`-separated, among `patterns` (every file when empty): the
/// tracked ones and the new ones that are not ignored (R477-F3, as leakcheck since BC-2941: the gate runs before
/// `git add`), a tracked file deleted from the working tree left out.
pub fn working_files(repo: &Path, patterns: &[&str]) -> Result<BTreeSet<String>, String> {
    let mut args = vec![
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    if !patterns.is_empty() {
        args.push("--");
        args.extend(patterns);
    }
    let out = crate::gaterun::output_within(
        crate::gitcmd::git(repo).args(&args),
        crate::gaterun::SHORT_LIMIT,
    )
    .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err("git ls-files failed".to_owned());
    }
    Ok(out
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .filter(|p| repo.join(p).is_file())
        .collect())
}

/// The patterns of the files the step checks.
pub const SCRIPT_PATTERNS: [&str; 3] = ["*.ps1", "*.psm1", "*.psd1"];

/// Whether `path` is a PowerShell file the step checks.
pub fn is_script(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".ps1", ".psm1", ".psd1"]
        .iter()
        .any(|e| lower.ends_with(e))
}

/// The paths the step reads among `files` (repository paths, `/`-separated): every script, every other file under
/// `scripts/`, the analyzer settings, and the files of `files` a script names by a path ([`named_paths`]). A
/// script that cannot be read is an error. The gate's scope uses it too (R477-F2): a change to any of these paths
/// runs the step.
pub fn input_paths(repo: &Path, files: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let mut inputs: BTreeSet<String> = files
        .iter()
        .filter(|p| is_script(p) || p.starts_with("scripts/"))
        .cloned()
        .collect();
    inputs.insert("PSScriptAnalyzerSettings.psd1".to_owned());
    let mut named = BTreeSet::new();
    for path in inputs.iter().filter(|p| is_script(p)) {
        let content = std::fs::read(repo.join(path)).map_err(|e| format!("{path}: {e}"))?;
        named.extend(named_paths(path, &String::from_utf8_lossy(&content), files));
    }
    inputs.extend(named);
    Ok(inputs)
}

/// The input files of the step with their working-tree contents. A listed file that cannot be read is an error.
pub fn input_files(repo: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let files = working_files(repo, &[])?;
    let mut out = Vec::new();
    for path in input_paths(repo, &files)? {
        let content = std::fs::read(repo.join(&path)).map_err(|e| format!("{path}: {e}"))?;
        out.push((path, content));
    }
    Ok(out)
}

/// The standard output of `script` in `shell`, which must exit 0.
fn shell_output(shell: &str, script: &str) -> Result<String, String> {
    let out = crate::gaterun::output_within(
        crate::powershell::shell_command(shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            .arg("-EncodedCommand")
            .arg(crate::powershell::encoded_command(script)),
        crate::gaterun::TOOL_LIMIT,
    )
    .map_err(|e| format!("cannot run {shell}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{shell} could not report its versions"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The versions of both shells, of every installed PSScriptAnalyzer and of Windows.
pub fn tool_versions() -> Result<String, String> {
    let pwsh = shell_output("pwsh.exe", PWSH_VERSIONS)?;
    let powershell = shell_output("powershell.exe", POWERSHELL_VERSIONS)?;
    if !pwsh.contains("PSScriptAnalyzer ") || !powershell.contains("powershell ") {
        return Err("the shells' versions are incomplete".to_owned());
    }
    Ok(format!("{pwsh}\n{powershell}"))
}

/// The key of the step's current inputs.
pub fn current_key(repo: &Path) -> Result<String, String> {
    let tools = tool_versions()?;
    let files = input_files(repo)?;
    Ok(key(&CODE, &tools, &files))
}

/// The pass record of the target directory of `repo`.
pub fn record_path(repo: &Path) -> PathBuf {
    crate::checklock::target_dir(repo).join(RECORD)
}

/// Whether the pass record at `record` holds `key`.
pub fn passed_before(record: &Path, key: &str) -> bool {
    std::fs::read_to_string(record).is_ok_and(|t| t.trim() == key)
}

/// Records a pass with `key` at `record`.
pub fn record_pass(record: &Path, key: &str) -> Result<(), String> {
    if let Some(dir) = record.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(record, format!("{key}\n")).map_err(|e| e.to_string())
}

/// Removes the pass record at `record` (a failing run).
pub fn forget(record: &Path) {
    let _ = std::fs::remove_file(record);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<(String, Vec<u8>)> {
        vec![
            ("scripts/a.ps1".to_owned(), b"Write-Output 'a'".to_vec()),
            ("scripts/b.psm1".to_owned(), b"function B {}".to_vec()),
        ]
    }

    const TOOLS: &str = "pwsh 7.5.4\nPSScriptAnalyzer 1.25.0 C:\\m\npowershell 5.1";

    #[test]
    fn equal_inputs_give_equal_keys_in_any_order() {
        let mut reversed = files();
        reversed.reverse();
        assert_eq!(
            key(&["code"], TOOLS, &files()),
            key(&["code"], TOOLS, &reversed)
        );
    }

    #[test]
    fn a_changed_file_content_changes_the_key() {
        let mut changed = files();
        changed[1].1.push(b' ');
        assert_ne!(
            key(&["code"], TOOLS, &files()),
            key(&["code"], TOOLS, &changed)
        );
    }

    #[test]
    fn a_renamed_added_or_removed_file_changes_the_key() {
        let base = key(&["code"], TOOLS, &files());
        let mut renamed = files();
        renamed[0].0 = "scripts/c.ps1".to_owned();
        let mut added = files();
        added.push(("scripts/d.ps1".to_owned(), Vec::new()));
        let removed = &files()[..1];
        for other in [&renamed[..], &added[..], removed] {
            assert_ne!(base, key(&["code"], TOOLS, other));
        }
    }

    #[test]
    fn a_tool_version_change_changes_the_key() {
        let base = key(&["code"], TOOLS, &files());
        for tools in [
            TOOLS.replace("pwsh 7.5.4", "pwsh 7.5.5"),
            TOOLS.replace("PSScriptAnalyzer 1.25.0", "PSScriptAnalyzer 1.24.0"),
            TOOLS.replace("powershell 5.1", "powershell 5.1.1"),
        ] {
            assert_ne!(base, key(&["code"], &tools, &files()), "{tools}");
        }
    }

    #[test]
    fn a_change_of_the_step_code_changes_the_key() {
        assert_ne!(
            key(&["code"], TOOLS, &files()),
            key(&["code2"], TOOLS, &files())
        );
    }

    /// Moving bytes between a path and its content, or between two files, never gives the same key.
    #[test]
    fn framing_keeps_boundaries_apart() {
        let a = vec![("scripts/a".to_owned(), b"bc".to_vec())];
        let b = vec![("scripts/ab".to_owned(), b"c".to_vec())];
        assert_ne!(key(&[], TOOLS, &a), key(&[], TOOLS, &b));
    }

    fn tracked() -> BTreeSet<String> {
        [
            "crates/perfy-broker/src/setup/plan.rs",
            "crates/perfy-broker/src/broker/pins.rs",
            "crates/perfy-broker/src/broker/host.rs",
            "installer/perfy.wxs",
            "installer/expected/tables.txt",
            "scripts/admin/PerfyAdmin.psm1",
            "scripts/admin/tests/MsiUpgrade.Tests.ps1",
            "Cargo.toml",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn files_named_from_the_repository_root_or_the_script_folder_are_inputs() {
        let text = r#"
$repo = Join-Path $PSScriptRoot '..\..\..'
$plan = [System.IO.File]::ReadAllText((Join-Path $repo 'crates\perfy-broker\src\setup\plan.rs'))
$wxs = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\..\installer\perfy.wxs'))
$m = Join-Path $PSScriptRoot "..\PerfyAdmin.psm1"
$t = Get-Content -LiteralPath "$repo\installer\expected\tables.txt" # it's the golden
"#;
        let named = named_paths("scripts/admin/tests/MsiUpgrade.Tests.ps1", text, &tracked());
        assert_eq!(
            named.into_iter().collect::<Vec<_>>(),
            [
                "crates/perfy-broker/src/setup/plan.rs",
                "installer/expected/tables.txt",
                "installer/perfy.wxs",
                "scripts/admin/PerfyAdmin.psm1",
            ]
        );
    }

    #[test]
    fn a_named_folder_brings_every_tracked_file_under_it() {
        let named = named_paths(
            "scripts/admin/tests/X.Tests.ps1",
            r"$d = Join-Path $repo 'crates\perfy-broker\src\broker'",
            &tracked(),
        );
        assert_eq!(
            named.into_iter().collect::<Vec<_>>(),
            [
                "crates/perfy-broker/src/broker/host.rs",
                "crates/perfy-broker/src/broker/pins.rs"
            ]
        );
    }

    #[test]
    fn plain_words_and_single_segment_folders_are_not_inputs() {
        let named = named_paths(
            "scripts/admin/tests/X.Tests.ps1",
            "Write-Output 'Perfy' 'installer' 'crates' 'C:\\x\\tmp'",
            &tracked(),
        );
        assert!(named.is_empty(), "{named:?}");
    }

    #[test]
    fn a_root_file_named_alone_is_an_input() {
        let named = named_paths(
            "scripts/dev/x.ps1",
            "Join-Path $repo 'Cargo.toml'",
            &tracked(),
        );
        assert_eq!(named.into_iter().collect::<Vec<_>>(), ["Cargo.toml"]);
    }

    #[test]
    fn a_pass_is_recorded_and_read_back_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("perfy-xtask-pscache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let record = dir.join(RECORD);
        assert!(!passed_before(&record, "k1"));
        record_pass(&record, "k1").expect("record");
        assert!(passed_before(&record, "k1"));
        assert!(!passed_before(&record, "k2"));
        forget(&record);
        assert!(!passed_before(&record, "k1"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
