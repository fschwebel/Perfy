//! PowerShell checks for every script of the working tree (tracked, or new and not ignored): ASCII only, parses
//! in Windows PowerShell 5.1 and in PowerShell 7, and passes PSScriptAnalyzer with the repository settings.
//!
//! File lists reach PowerShell through an environment variable and the scripts through
//! `-EncodedCommand`, so no path or code is ever spliced into a command line.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Item 333: how long one PowerShell process of the step may run (an analyzer process, a parse check, a behaviour
/// test): several times the whole step's normal duration (75-110 s). A process that runs longer is killed with its
/// tree and reported as a problem of the step, so a hung PSScriptAnalyzer (seen 2026-11-18: a crash, then 47
/// minutes at 0 % CPU) fails the step instead of holding the gate. The re-run of a crashed analysis has the same
/// limit.
const PROCESS_LIMIT: Duration = Duration::from_secs(600);

/// Item 371 (BC-3077): a command that runs `shell`. Windows PowerShell 5.1 (`powershell.exe`, by name or by path)
/// starts without the inherited `PSModulePath`: in a PowerShell 7 session that variable lists PowerShell 7's
/// module folders first, so 5.1 autoloaded PowerShell 7's `Microsoft.PowerShell.Security` and failed
/// (`CouldNotAutoloadMatchingModule` for `Get-AuthenticodeSignature`, which stopped `cargo xtask msi`); without the
/// variable, 5.1 builds its own default (its user, Program Files and System32 module folders). PowerShell 7 keeps
/// the variable, which it adjusts itself. pwsh cleans the variable when it starts `powershell.exe` itself, but not
/// for a child of a child such as xtask.
pub fn shell_command(shell: &str) -> Command {
    // R477-F10: a bare name is found on PATH only, never in the folder of xtask.exe.
    let mut command = if shell.contains(['\\', '/']) {
        Command::new(shell)
    } else {
        crate::progpath::command(shell)
    };
    if windows_powershell(shell) {
        command.env_remove("PSModulePath");
    }
    command
}

/// Whether `shell` names Windows PowerShell 5.1: `powershell.exe`, with or without a folder, in any case.
fn windows_powershell(shell: &str) -> bool {
    Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("powershell.exe"))
}

/// The message of a PowerShell process that did not run to its end: "cannot run <shell>: <cause>", or, for a
/// process that ran past its limit, "<shell> timed out after N s; its process tree was killed".
fn run_error(shell: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::TimedOut {
        format!("{shell} {e}")
    } else {
        format!("cannot run {shell}: {e}")
    }
}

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

/// Prefix of the lines the analyzer script writes to tell the gate's log about a recovered analyzer crash.
const NOTE_PREFIX: &str = "powershell: ";

/// Runs PSScriptAnalyzer on every file listed in `PERFY_PS_FILES` (PowerShell 7). Fails closed: a missing
/// settings file, a missing script, an analyzer crash that repeats or an empty list fails the step.
/// PSScriptAnalyzer 1.25.0 intermittently throws (a null reference, "more than one dynamic module in each dynamic
/// assembly") on a file that passes alone (BC-2915). The throw comes from state the analyzer left in its process
/// after the earlier files, so a re-run in the same process throws again (BC-2922): a throw is not a finding, the
/// file is listed on a `RETRY_PREFIX` line with a note line (`NOTE_PREFIX`), and [`analyze`] analyses the listed
/// files once more in a new process, started with `PERFY_PSSA_LAST=1`, where a throw fails the step. Findings are
/// never retried.
const ANALYZE_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Import-Module PSScriptAnalyzer
if (-not (Test-Path -LiteralPath $env:PERFY_PSSA_SETTINGS -PathType Leaf)) {
    Write-Output 'PSScriptAnalyzer settings file not found'
    exit 1
}
$last = $env:PERFY_PSSA_LAST -eq '1'
$failed = 0
$analysed = 0
$retried = 0
foreach ($f in ($env:PERFY_PS_FILES -split "`n")) {
    if (-not $f) { continue }
    if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
        $failed++
        Write-Output ("{0}: file not found" -f $f)
        continue
    }
    try {
        $results = @(Invoke-ScriptAnalyzer -Path $f -Settings $env:PERFY_PSSA_SETTINGS)
    } catch {
        $message = ($_.Exception.Message -replace '\s+', ' ').Trim()
        if ($last) {
            $failed++
            Write-Output ("{0}: PSScriptAnalyzer crashed again in a new process ({1})" -f $f, $message)
        } else {
            $retried++
            Write-Output ("powershell: PSScriptAnalyzer crashed on {0} ({1}); re-run in a new process" -f $f, $message)
            Write-Output ("powershell-retry: {0}" -f $f)
        }
        continue
    }
    foreach ($r in $results) {
        $failed++
        Write-Output ("{0}:{1}: {2}: {3}" -f $f, $r.Line, $r.RuleName, $r.Message)
    }
    $analysed++
}
if ($analysed + $retried -eq 0) {
    Write-Output 'no script was analysed'
    exit 1
}
if ($failed -gt 0) { exit 1 } else { exit 0 }
"#;

/// Prefix of the lines that list a file to analyse again in a new process (`ANALYZE_SCRIPT`).
const RETRY_PREFIX: &str = "powershell-retry: ";

/// The note lines (`NOTE_PREFIX`) of a script's output: recovered analyzer crashes, which the gate prints even
/// when the step passes.
fn notes(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(NOTE_PREFIX))
        .collect()
}

/// The files of a script's output to analyse again in a new process (`RETRY_PREFIX`).
fn retries(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix(RETRY_PREFIX))
        .collect()
}

/// One run of `ANALYZE_SCRIPT` in a new `pwsh.exe`, after `prelude` (empty except in tests). Returns whether it
/// exited 0, and its standard output and error.
fn run_analyzer(
    files: &str,
    settings: &Path,
    prelude: &str,
    env: &[(&str, &std::ffi::OsStr)],
    last: bool,
    limit: Duration,
) -> Result<(bool, String, String), String> {
    let mut command = shell_command("pwsh.exe");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
        ])
        .arg("-EncodedCommand")
        .arg(encoded_command(&format!("{prelude}{ANALYZE_SCRIPT}")))
        .env("PERFY_PS_FILES", files)
        .env("PERFY_PSSA_SETTINGS", settings)
        .env("PERFY_PSSA_LAST", if last { "1" } else { "0" });
    for (name, value) in env {
        command.env(name, value);
    }
    let out = crate::gaterun::output_within(&mut command, limit)
        .map_err(|e| run_error("pwsh.exe", &e))?;
    if out.status.success() {
        return Ok((
            true,
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::new(),
        ));
    }
    let code = out.status.code().unwrap_or(-1);
    Ok((
        false,
        String::from_utf8_lossy(&out.stdout).into_owned(),
        format!(
            "exit {code}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    ))
}

/// PSScriptAnalyzer on `files` (newline-separated), with the files whose analysis threw analysed once more in a
/// new process (BC-2922). Returns the note lines to print and the problems found (empty when the step passes).
fn analyze(
    files: &str,
    settings: &Path,
    prelude: &str,
    env: &[(&str, &std::ffi::OsStr)],
    limit: Duration,
) -> (Vec<String>, Vec<String>) {
    let mut found = Vec::new();
    let mut noted = Vec::new();
    let mut retry = Vec::new();
    match run_analyzer(files, settings, prelude, env, false, limit) {
        Ok((ok, stdout, stderr)) => {
            noted.extend(notes(&stdout).into_iter().map(str::to_owned));
            retry.extend(retries(&stdout).into_iter().map(str::to_owned));
            if !ok {
                found.push(format!(
                    "PSScriptAnalyzer findings in pwsh.exe ({stderr}): {}",
                    stdout.trim()
                ));
            }
        }
        Err(e) => found.push(e),
    }
    if !retry.is_empty() {
        match run_analyzer(&retry.join("\n"), settings, prelude, env, true, limit) {
            Ok((true, _, _)) => {}
            Ok((false, stdout, stderr)) => found.push(format!(
                "PSScriptAnalyzer in a new process ({stderr}): {}",
                stdout.trim()
            )),
            Err(e) => found.push(e),
        }
    }
    (noted, found)
}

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

/// The scripts the step checks: every `.ps1`, `.psm1` and `.psd1` file of the working tree, tracked or new and not
/// ignored (R477-F3: the gate runs before `git add`, BC-2941), a deleted one left out.
fn scripts(repo: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(
        crate::pscache::working_files(repo, &crate::pscache::SCRIPT_PATTERNS)?
            .into_iter()
            .map(|p| repo.join(p))
            .collect(),
    )
}

/// Runs a script in a shell; returns its standard output on success.
fn run_shell(shell: &str, script: &str, files: &str, settings: &Path) -> Result<String, String> {
    let out = crate::gaterun::output_within(
        shell_command(shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            .arg("-EncodedCommand")
            .arg(encoded_command(script))
            .env("PERFY_PS_FILES", files)
            .env("PERFY_PSSA_SETTINGS", settings),
        PROCESS_LIMIT,
    )
    .map_err(|e| run_error(shell, &e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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

/// How many processes analyse the scripts at the same time, each a share of the files (#213 GATE-SPEED).
const ANALYZER_PROCESSES: usize = 4;

/// How many behaviour tests run at the same time (each in its own shell process, with its own temporary folders).
const TEST_PROCESSES: usize = 8;

/// The gate's PowerShell step: [`problems`], skipped when its inputs equal those of a passing run
/// ([`crate::pscache`]) unless `use_cache` is false. A passing run records its key; a failing one removes it.
pub fn step(repo: &Path, use_cache: bool) -> Vec<String> {
    let record = crate::pscache::record_path(repo);
    let before = crate::pscache::current_key(repo);
    if let Ok(key) = &before
        && use_cache
        && crate::pscache::passed_before(&record, key)
    {
        println!("powershell: unchanged since a passing run ({})", &key[..12]);
        return Vec::new();
    }
    if let Err(e) = &before {
        println!("powershell: no pass record used ({e}); the step runs");
    }
    let found = problems(repo);
    if !found.is_empty() {
        crate::pscache::forget(&record);
        return found;
    }
    match (before, crate::pscache::current_key(repo)) {
        (Ok(before), Ok(after)) if before == after => {
            if let Err(e) = crate::pscache::record_pass(&record, &after) {
                println!("powershell: the pass could not be recorded: {e}");
            }
        }
        (Ok(_), Ok(_)) => {
            println!("powershell: an input changed during the run; the pass is not recorded")
        }
        _ => {}
    }
    found
}

/// Splits `files` (with their sizes) into at most `groups` lists of similar total size, the largest file first;
/// each list keeps the order of `files`. No list is empty.
fn balanced(files: &[(PathBuf, u64)], groups: usize) -> Vec<Vec<PathBuf>> {
    let groups = groups.clamp(1, files.len().max(1));
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(files[i].1));
    let mut load = vec![0u64; groups];
    let mut member = vec![Vec::new(); groups];
    for i in order {
        let g = (0..groups).min_by_key(|&g| load[g]).unwrap_or(0);
        load[g] += files[i].1;
        member[g].push(i);
    }
    member
        .into_iter()
        .filter(|m| !m.is_empty())
        .map(|mut m| {
            m.sort_unstable();
            m.into_iter().map(|i| files[i].0.clone()).collect()
        })
        .collect()
}

fn joined(files: &[PathBuf]) -> String {
    files
        .iter()
        .map(|f| f.display().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs all PowerShell checks; returns the problems found. The parse checks, the analyzer processes and the
/// behaviour tests run at the same time; the problems come back in the same order whatever ends first.
pub fn problems(repo: &Path) -> Vec<String> {
    let files = match scripts(repo) {
        Ok(f) => f,
        Err(e) => return vec![e],
    };
    if files.is_empty() {
        return vec!["no PowerShell script found (scripts/admin must exist)".to_owned()];
    }
    let mut out = Vec::new();
    let mut sized = Vec::new();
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
                sized.push((file.clone(), bytes.len() as u64));
            }
            Err(e) => {
                out.push(format!("{}: {e}", file.display()));
                sized.push((file.clone(), 0));
            }
        }
    }
    let list = joined(&files);
    let settings = repo.join("PSScriptAnalyzerSettings.psd1");
    let groups = balanced(&sized, ANALYZER_PROCESSES);
    let panicked = |what: &str| vec![format!("the {what} panicked")];
    std::thread::scope(|s| {
        let parses: Vec<_> = ["powershell.exe", "pwsh.exe"]
            .into_iter()
            .map(|shell| {
                let (list, settings) = (&list, &settings);
                s.spawn(move || run_shell(shell, PARSE_SCRIPT, list, settings))
            })
            .collect();
        let analyses: Vec<_> = groups
            .iter()
            .map(|group| {
                let settings = &settings;
                s.spawn(move || analyze(&joined(group), settings, "", &[], PROCESS_LIMIT))
            })
            .collect();
        let tests = s.spawn(|| behaviour_tests(&files));
        for parse in parses {
            match parse.join() {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => out.push(format!("parse errors in {e}")),
                Err(_) => out.extend(panicked("parse check")),
            }
        }
        for analysis in analyses {
            match analysis.join() {
                Ok((noted, found)) => {
                    for note in noted {
                        println!("{note}");
                    }
                    out.extend(found);
                }
                Err(_) => out.extend(panicked("analyzer run")),
            }
        }
        out.extend(tests.join().unwrap_or_else(|_| panicked("behaviour tests")));
    });
    out
}

/// One behaviour test in one shell: the problem, if it failed.
fn behaviour_test(test: &Path, shell: &str) -> Option<String> {
    let result = crate::gaterun::output_within(
        shell_command(shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(test),
        PROCESS_LIMIT,
    );
    match result {
        Ok(o) if o.status.success() => None,
        Ok(o) => Some(format!(
            "{} failed in {shell}: {}",
            test.display(),
            String::from_utf8_lossy(&o.stdout).trim()
        )),
        Err(e) => Some(format!("{}: {}", test.display(), run_error(shell, &e))),
    }
}

/// Runs every `*.Tests.ps1` behaviour test of the working tree in both Windows PowerShell 5.1 and PowerShell 7, up to
/// [`TEST_PROCESSES`] at a time (each test uses its own temporary folders and `perfy-test-<id>` names); the
/// problems are in test order, the 5.1 run of each test first.
fn behaviour_tests(files: &[PathBuf]) -> Vec<String> {
    let tests: Vec<&PathBuf> = files
        .iter()
        .filter(|f| {
            f.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".Tests.ps1"))
        })
        .collect();
    if tests.is_empty() {
        return vec!["no PowerShell behaviour test (*.Tests.ps1) found".to_owned()];
    }
    let jobs: Vec<(&PathBuf, &str)> = tests
        .iter()
        .flat_map(|t| [(*t, "powershell.exe"), (*t, "pwsh.exe")])
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(vec![None; jobs.len()]);
    std::thread::scope(|s| {
        for _ in 0..TEST_PROCESSES.min(jobs.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((test, shell)) = jobs.get(i) else {
                        break;
                    };
                    let problem = behaviour_test(test, shell);
                    if let Ok(mut r) = results.lock() {
                        r[i] = Some(problem);
                    }
                }
            });
        }
    });
    let results = results.into_inner().unwrap_or_default();
    jobs.iter()
        .enumerate()
        .filter_map(|(i, (test, shell))| match results.get(i) {
            Some(Some(problem)) => problem.clone(),
            _ => Some(format!("{} in {shell}: no result", test.display())),
        })
        .collect()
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

    /// Whether `command` removes `PSModulePath` from the environment its child inherits.
    fn drops_module_path(command: &Command) -> bool {
        command
            .get_envs()
            .any(|(k, v)| k.eq_ignore_ascii_case("PSModulePath") && v.is_none())
    }

    /// Item 371 (BC-3077): Windows PowerShell 5.1, by name, by path or in another case, never inherits a
    /// PowerShell 7 session's module path.
    #[test]
    fn windows_powershell_starts_without_the_inherited_module_path() {
        for shell in [
            "powershell.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "PowerShell.EXE",
        ] {
            assert!(drops_module_path(&shell_command(shell)), "{shell}");
        }
    }

    /// Item 371: PowerShell 7 keeps the module path, which it adjusts itself.
    #[test]
    fn powershell_7_keeps_the_module_path() {
        assert!(!drops_module_path(&shell_command("pwsh.exe")));
    }

    /// R477-F3 (BC-2941): a new script that is not staged yet is checked (here its parse error is found); an
    /// ignored one and a tracked one deleted from the working tree are not listed.
    #[test]
    fn an_unstaged_new_script_is_checked() {
        let dir = crate::scratch::Scratch::at("xtask-ps", "untracked");
        std::fs::create_dir_all(dir.join("scripts")).expect("create");
        let git = |args: &[&str]| {
            let ok = crate::gitcmd::git(&dir)
                .args(args)
                .output()
                .is_ok_and(|o| o.status.success());
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join(".gitignore"), "ignored.ps1\n").expect("write");
        std::fs::write(dir.join("scripts").join("a.ps1"), "Write-Output 'a'\r\n").expect("write");
        std::fs::write(dir.join("gone.psm1"), "function G {}\r\n").expect("write");
        git(&["add", ".gitignore", "scripts/a.ps1", "gone.psm1"]);
        std::fs::remove_file(dir.join("gone.psm1")).expect("delete");
        std::fs::write(dir.join("scripts").join("new.ps1"), "if ($x {\r\n").expect("write");
        std::fs::write(dir.join("ignored.ps1"), "if (\r\n").expect("write");
        let files = scripts(&dir).expect("listed");
        let names: Vec<String> = files
            .iter()
            .map(|f| {
                f.strip_prefix(&*dir)
                    .expect("inside")
                    .display()
                    .to_string()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(names, ["scripts/a.ps1", "scripts/new.ps1"]);
        let parsed = run_shell(
            "pwsh.exe",
            PARSE_SCRIPT,
            &joined(&files),
            &dir.join("s.psd1"),
        );
        assert!(
            parsed.as_ref().is_err_and(|e| e.contains("new.ps1:1:")),
            "{parsed:?}"
        );
    }

    #[test]
    fn non_ascii_lines_reports_line_numbers() {
        assert!(non_ascii_lines(b"Write-Output 'ok'\r\n\tx\n").is_empty());
        assert_eq!(non_ascii_lines("a\nb\u{e9}\nc\x1bd\n".as_bytes()), [2, 3]);
    }

    #[test]
    fn notes_keeps_only_the_recovered_crash_lines() {
        let stdout = "a.ps1:3: PSFake: bad\r\npowershell: PSScriptAnalyzer crashed on a.ps1 (x); re-run once\r\n";
        assert_eq!(
            notes(stdout),
            ["powershell: PSScriptAnalyzer crashed on a.ps1 (x); re-run once"]
        );
    }

    /// A stand-in `Invoke-ScriptAnalyzer`, defined before the script runs: a function wins over the cmdlet
    /// the script's `Import-Module` brings in. It counts its calls in a file, appends its process id to another,
    /// and behaves as `PERFY_FAKE_MODE` says (`clean`, `finding`, `crash-once`, `crash-always`).
    const FAKE_ANALYZER: &str = r#"
function Invoke-ScriptAnalyzer {
    param($Path, $Settings)
    $n = 0
    if (Test-Path -LiteralPath $env:PERFY_FAKE_COUNTER) { $n = [int](Get-Content -LiteralPath $env:PERFY_FAKE_COUNTER) }
    $n++
    Set-Content -LiteralPath $env:PERFY_FAKE_COUNTER -Value $n
    Add-Content -LiteralPath $env:PERFY_FAKE_PIDS -Value $PID
    switch ($env:PERFY_FAKE_MODE) {
        'finding' { [pscustomobject]@{ Line = 3; RuleName = 'PSFake'; Message = 'bad thing' } }
        'crash-once' { if ($n -eq 1) { throw 'Object reference not set to an instance of an object.' } }
        'crash-always' { throw ('crash number ' + $n) }
        'hang' { Start-Sleep -Seconds 600 }
        'crash-then-hang' { if ($n -eq 1) { throw 'Object reference not set to an instance of an object.' } else { Start-Sleep -Seconds 600 } }
    }
}
"#;

    /// The result of [`analyze`] against the stand-in analyzer on one script.
    struct Fake {
        noted: Vec<String>,
        found: Vec<String>,
        calls: u32,
        processes: usize,
    }

    /// Runs [`analyze`] against the stand-in analyzer on one script: the notes, the problems, how many times the
    /// analyzer was called and in how many processes.
    fn analyse_with_fake(case: &str, mode: &str, script_exists: bool) -> Fake {
        analyse_with_fake_within(case, mode, script_exists, Duration::from_secs(600))
    }

    fn analyse_with_fake_within(
        case: &str,
        mode: &str,
        script_exists: bool,
        limit: Duration,
    ) -> Fake {
        let dir =
            std::env::temp_dir().join(format!("perfy-xtask-pssa-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the test folder");
        let settings = dir.join("settings.psd1");
        std::fs::write(&settings, "@{}").expect("write the settings");
        let script = dir.join("a.ps1");
        if script_exists {
            std::fs::write(&script, "Write-Output 'x'").expect("write the script");
        }
        let counter = dir.join("calls.txt");
        let pids = dir.join("pids.txt");
        let env: [(&str, &std::ffi::OsStr); 3] = [
            ("PERFY_FAKE_MODE", mode.as_ref()),
            ("PERFY_FAKE_COUNTER", counter.as_os_str()),
            ("PERFY_FAKE_PIDS", pids.as_os_str()),
        ];
        let (noted, found) = analyze(
            &script.display().to_string(),
            &settings,
            FAKE_ANALYZER,
            &env,
            limit,
        );
        let calls = std::fs::read_to_string(&counter)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0);
        let processes = std::fs::read_to_string(&pids)
            .map(|t| {
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
            })
            .unwrap_or(0);
        let _ = std::fs::remove_dir_all(&dir);
        Fake {
            noted,
            found,
            calls,
            processes,
        }
    }

    #[test]
    fn a_clean_file_is_analysed_once_and_passes() {
        let f = analyse_with_fake("clean", "clean", true);
        assert_eq!(
            (f.calls, f.found.len(), f.noted.len()),
            (1, 0, 0),
            "{:?}",
            f.found
        );
    }

    #[test]
    fn a_finding_fails_the_step_and_is_never_retried() {
        let f = analyse_with_fake("finding", "finding", true);
        assert_eq!(f.calls, 1);
        assert!(
            f.found.len() == 1 && f.found[0].contains("a.ps1:3: PSFake: bad thing"),
            "{:?}",
            f.found
        );
    }

    /// BC-2922: the analyzer's crash comes from state left in its process, so the retry runs in a new one.
    #[test]
    fn one_analyzer_crash_is_retried_in_a_new_process_with_a_visible_note_and_the_step_passes() {
        let f = analyse_with_fake("crash-once", "crash-once", true);
        assert_eq!((f.calls, f.processes), (2, 2), "{:?}", f.found);
        assert!(f.found.is_empty(), "{:?}", f.found);
        assert_eq!(f.noted.len(), 1, "{:?}", f.noted);
        assert!(
            f.noted[0].contains("PSScriptAnalyzer crashed on")
                && f.noted[0].contains("a.ps1")
                && f.noted[0].contains("Object reference not set to an instance of an object.")
                && f.noted[0].ends_with("; re-run in a new process"),
            "{:?}",
            f.noted
        );
    }

    #[test]
    fn a_second_crash_in_the_new_process_fails_the_step_with_both_messages() {
        let f = analyse_with_fake("crash-always", "crash-always", true);
        assert_eq!((f.calls, f.processes), (2, 2));
        assert!(
            f.noted.len() == 1 && f.noted[0].contains("(crash number 1)"),
            "{:?}",
            f.noted
        );
        assert!(
            f.found.len() == 1
                && f.found[0].contains("crashed again in a new process (crash number 2)"),
            "{:?}",
            f.found
        );
    }

    /// Item 333: an analyzer that hangs (it was seen waiting at 0 % CPU for 47 minutes) is killed at its limit
    /// and fails the step with the timeout in its problem, instead of the step waiting for it.
    #[test]
    fn a_hung_analyzer_is_killed_at_its_limit_and_fails_the_step() {
        let start = std::time::Instant::now();
        let f = analyse_with_fake_within("hang", "hang", true, Duration::from_secs(8));
        assert!(start.elapsed() < Duration::from_secs(120), "{:?}", f.found);
        assert!(
            f.found.len() == 1 && f.found[0].contains("pwsh.exe timed out after 8 s"),
            "{:?}",
            f.found
        );
        assert_eq!(f.calls, 1);
    }

    /// Item 333: the re-run of a crashed analysis in a new process has the limit too: the crash is retried, the
    /// retry hangs, the step fails with the timeout and keeps the note of the first crash.
    #[test]
    fn a_hung_retry_after_a_crash_is_killed_at_its_limit_and_fails_the_step() {
        let start = std::time::Instant::now();
        let f = analyse_with_fake_within(
            "retry-hang",
            "crash-then-hang",
            true,
            Duration::from_secs(8),
        );
        assert!(start.elapsed() < Duration::from_secs(120), "{:?}", f.found);
        assert_eq!((f.calls, f.processes), (2, 2), "{:?}", f.found);
        assert_eq!(f.noted.len(), 1, "{:?}", f.noted);
        assert!(
            f.found.len() == 1 && f.found[0].contains("pwsh.exe timed out after 8 s"),
            "{:?}",
            f.found
        );
    }

    #[test]
    fn a_missing_script_fails_the_step_without_calling_the_analyzer() {
        let f = analyse_with_fake("missing", "clean", false);
        assert_eq!(f.calls, 0);
        assert!(
            f.found.len() == 1 && f.found[0].contains("file not found"),
            "{:?}",
            f.found
        );
    }
}
