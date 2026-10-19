//! PowerShell checks for every tracked script: ASCII only, parses in Windows PowerShell 5.1 and in
//! PowerShell 7, and passes PSScriptAnalyzer with the repository settings.
//!
//! File lists reach PowerShell through an environment variable and the scripts through
//! `-EncodedCommand`, so no path or code is ever spliced into a command line.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Parses every file listed in `PERFY_PS_FILES`; valid in Windows PowerShell 5.1 and PowerShell 7.
const PARSE_SCRIPT: &str = r#"
$failed = 0
foreach ($f in ($env:PERFY_PS_FILES -split "`n")) {
    if (-not $f) { continue }
    $tokens = $null; $errors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($f, [ref]$tokens, [ref]$errors)
    foreach ($e in $errors) {
        $failed++
        Write-Output ("{0}:{1}: {2}" -f $f, $e.Extent.StartLineNumber, $e.Message)
    }
}
if ($failed -gt 0) { exit 1 } else { exit 0 }
"#;

/// Runs PSScriptAnalyzer on every file listed in `PERFY_PS_FILES` (PowerShell 7). Fails closed: a missing
/// settings file, a missing script, an analyzer error or an empty list fails the step. PSScriptAnalyzer
/// 1.25.0 intermittently throws a null-reference error (about one gate run in seven on this machine), so
/// a file is analysed up to three times and the step fails only if every attempt throws.
const ANALYZE_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Import-Module PSScriptAnalyzer
if (-not (Test-Path -LiteralPath $env:PERFY_PSSA_SETTINGS -PathType Leaf)) {
    Write-Output 'PSScriptAnalyzer settings file not found'
    exit 1
}
$failed = 0
$analysed = 0
foreach ($f in ($env:PERFY_PS_FILES -split "`n")) {
    if (-not $f) { continue }
    if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
        $failed++
        Write-Output ("{0}: file not found" -f $f)
        continue
    }
    $results = $null
    for ($attempt = 1; $null -eq $results; $attempt++) {
        try {
            $results = @(Invoke-ScriptAnalyzer -Path $f -Settings $env:PERFY_PSSA_SETTINGS)
        } catch {
            if ($attempt -ge 3) { throw }
        }
    }
    foreach ($r in $results) {
        $failed++
        Write-Output ("{0}:{1}: {2}: {3}" -f $f, $r.Line, $r.RuleName, $r.Message)
    }
    $analysed++
}
if ($analysed -eq 0) {
    Write-Output 'no script was analysed'
    exit 1
}
if ($failed -gt 0) { exit 1 } else { exit 0 }
"#;

/// Standard base64 (RFC 4648) without line breaks.
pub fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> shift) & 0x3f) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Encodes a script for `-EncodedCommand` (base64 of UTF-16LE).
pub fn encoded_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&bytes)
}

/// Returns the non-ASCII positions (1-based line numbers) of a script, if any.
pub fn non_ascii_lines(text: &[u8]) -> Vec<usize> {
    let mut lines = Vec::new();
    for (index, line) in text.split(|&b| b == b'\n').enumerate() {
        if line
            .iter()
            .any(|&b| b > 0x7e || (b < 0x20 && b != b'\t' && b != b'\r'))
        {
            lines.push(index + 1);
        }
    }
    lines
}

fn tracked_scripts(repo: &Path) -> Result<Vec<PathBuf>, String> {
    let out = crate::gitcmd::git(repo)
        .args(["ls-files", "-z", "--", "*.ps1", "*.psm1", "*.psd1"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err("git ls-files failed".to_owned());
    }
    Ok(out
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| repo.join(String::from_utf8_lossy(s).as_ref()))
        .collect())
}

fn run_shell(shell: &str, script: &str, files: &str, settings: &Path) -> Result<(), String> {
    let out = Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
        ])
        .arg("-EncodedCommand")
        .arg(encoded_command(script))
        .env("PERFY_PS_FILES", files)
        .env("PERFY_PSSA_SETTINGS", settings)
        .output()
        .map_err(|e| format!("cannot run {shell}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        // A terminating error goes to stderr: report both streams, or the cause is invisible.
        Err(format!(
            "{shell} (exit {}): {} {}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Runs all PowerShell checks; returns the problems found.
pub fn problems(repo: &Path) -> Vec<String> {
    let files = match tracked_scripts(repo) {
        Ok(f) => f,
        Err(e) => return vec![e],
    };
    if files.is_empty() {
        return vec!["no tracked PowerShell script found (scripts/admin must exist)".to_owned()];
    }
    let mut out = Vec::new();
    for file in &files {
        match std::fs::read(file) {
            Ok(bytes) => {
                let lines = non_ascii_lines(&bytes);
                if !lines.is_empty() {
                    out.push(format!(
                        "{} has non-ASCII or control characters on lines {lines:?}",
                        file.display()
                    ));
                }
            }
            Err(e) => out.push(format!("{}: {e}", file.display())),
        }
    }
    let list = files
        .iter()
        .map(|f| f.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let settings = repo.join("PSScriptAnalyzerSettings.psd1");
    for shell in ["powershell.exe", "pwsh.exe"] {
        if let Err(e) = run_shell(shell, PARSE_SCRIPT, &list, &settings) {
            out.push(format!("parse errors in {e}"));
        }
    }
    if let Err(e) = run_shell("pwsh.exe", ANALYZE_SCRIPT, &list, &settings) {
        out.push(format!("PSScriptAnalyzer findings in {e}"));
    }
    out.extend(behaviour_tests(&files));
    out
}

/// Runs every tracked `*.Tests.ps1` behaviour test in both Windows PowerShell 5.1 and PowerShell 7.
fn behaviour_tests(files: &[PathBuf]) -> Vec<String> {
    let mut out = Vec::new();
    let tests: Vec<&PathBuf> = files
        .iter()
        .filter(|f| {
            f.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".Tests.ps1"))
        })
        .collect();
    if tests.is_empty() {
        out.push("no PowerShell behaviour test (*.Tests.ps1) found".to_owned());
    }
    for test in tests {
        for shell in ["powershell.exe", "pwsh.exe"] {
            let result = Command::new(shell)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(test)
                .output();
            match result {
                Ok(o) if o.status.success() => {}
                Ok(o) => out.push(format!(
                    "{} failed in {shell}: {}",
                    test.display(),
                    String::from_utf8_lossy(&o.stdout).trim()
                )),
                Err(e) => out.push(format!("cannot run {shell}: {e}")),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_4648_vectors() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), expected, "{input:?}");
        }
    }

    #[test]
    fn encoded_command_is_utf16le_base64() {
        // "a" in UTF-16LE is 61 00.
        assert_eq!(encoded_command("a"), "YQA=");
    }

    #[test]
    fn non_ascii_lines_reports_line_numbers() {
        assert!(non_ascii_lines(b"Write-Output 'ok'\r\n\tx\n").is_empty());
        assert_eq!(non_ascii_lines("a\nb\u{e9}\nc\x1bd\n".as_bytes()), [2, 3]);
    }
}
