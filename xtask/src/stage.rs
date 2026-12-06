//! Staged admin flow, developer side (`cargo xtask stage <step> [--payload <file>=<sha256>]...`).
//!
//! Builds the bundle in memory as a ustar archive with explicit members only: the committed versions of
//! `scripts/admin/steps/<step>.ps1` (as `step.ps1`) and `scripts/admin/PerfyAdmin.psm1`, each payload
//! file (as `payload/<name>`, accepted only if its SHA-256 equals the audited value given on the command
//! line) and `STAGE.txt` (step, commit and the SHA-256 of every other member). The archive is written to a
//! new file that must not exist yet, and its SHA-256 is printed with the bootstrap to paste into an
//! elevated PowerShell 7 window. The bootstrap copies the archive into a fresh admin-only folder under
//! ProgramData, verifies the hash there, extracts it into `bundle\` and runs `bundle\step.ps1`, which
//! checks the staging folder and every extracted file against STAGE.txt before doing anything. See
//! docs/design/security-architecture.md section 8.

use crate::powershell::encoded_command;
use crate::sha256::{hex, sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// UTC timestamp `yyyymmddThhmmssZ` from seconds since the Unix epoch (proleptic Gregorian calendar).
pub fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// `^[0-9A-F]{64}$`
pub fn valid_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// `^S-1-(5-21|12-1)-[0-9]+-[0-9]+-[0-9]+-[0-9]+$`: a local or domain account SID, or a Microsoft Entra ID account
/// SID (item 211, D-08).
pub fn valid_account_sid(text: &str) -> bool {
    let Some(rest) = ["S-1-5-21-", "S-1-12-1-"]
        .iter()
        .find_map(|p| text.strip_prefix(p))
    else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// A drive-letter path made only of letters, digits, spaces and `._-\` (nothing PowerShell could read as
/// the end of a single-quoted string, including the typographic quotes U+2018 to U+201B).
pub fn valid_bundle_path(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2] == b'\\'
        && b[3..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b" ._-\\".contains(c))
}

/// The bootstrap pasted into an elevated `pwsh -NoProfile` window. ASCII only, at most 12 lines. The
/// inputs are validated here and again by the bootstrap itself before it uses them. `-NoProfile` must be
/// the first argument of the window's process: after `-File` or `-Command` pwsh would pass it to the script
/// instead (SG1A-F14).
pub fn bootstrap(bundle: &Path, sha256: &str, reader_sid: &str) -> Result<String, String> {
    let bundle = bundle.display().to_string();
    if !valid_bundle_path(&bundle) {
        return Err(format!(
            "the bundle path must use only letters, digits, spaces and ._-\\ (got {:?})",
            bundle.chars().count()
        ));
    }
    if !valid_sha256(sha256) {
        return Err("the bundle hash is not 64 upper-case hexadecimal digits".to_owned());
    }
    if !valid_account_sid(reader_sid) {
        return Err("the reader SID is not an account SID".to_owned());
    }
    // The whole bootstrap is one script block (`& { ... }`): pasted line by line or as one buffer, it parses
    // as a single statement, so a `throw` on any line stops every later line. The staging folder is created
    // with its descriptor under a random name and renamed: the rename fails if the name exists (SG1-F07).
    let text = [
        r#"& { $ErrorActionPreference = 'Stop'; $global:PSModuleAutoLoadingPreference = 'None'; $a = [Environment]::GetCommandLineArgs(); if ($PSVersionTable.PSEdition -ne 'Core' -or $a.Count -lt 2 -or $a[1] -ne '-NoProfile') { throw 'start the elevated window as pwsh -NoProfile: nothing was run' }"#.to_owned(),
        // A window started without Run as administrator failed only at the folder creation, with "This security ID
        // may not be assigned as the owner" (BC-294): refuse it before anything is imported or created.
        r#"if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'not elevated: start pwsh -NoProfile with Run as administrator: nothing was run' }"#.to_owned(),
        format!(r#"foreach ($m in 'Management', 'Security', 'Utility', 'Host') {{ Import-Module "$PSHOME\Modules\Microsoft.PowerShell.$m" }}; $bundle = '{bundle}'; $sha = '{sha256}'; $sid = '{reader_sid}'"#),
        r#"if ($sha -cnotmatch '\A[0-9A-F]{64}\z' -or $sid -cnotmatch '\AS-1-(5-21|12-1)-[0-9]+-[0-9]+-[0-9]+-[0-9]+\z') { throw 'malformed hash or SID: nothing was run' }"#.to_owned(),
        // R474-F3: the stamp in the invariant culture, so that the window's culture (th-TH, ar-SA) cannot write
        // another calendar's year into a name that still matches the staging pattern.
        "$dir = Join-Path $env:ProgramData ('PerfyAdmin-{0}-{1}' -f [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ', [System.Globalization.CultureInfo]::InvariantCulture), [guid]::NewGuid().ToString('N').Substring(0, 8)); $tmp = Join-Path $env:ProgramData ('PerfyAdmin-new-' + [guid]::NewGuid().ToString('N'))".to_owned(),
        "$sd = [System.Security.AccessControl.DirectorySecurity]::new(); $sd.SetSecurityDescriptorSddlForm(\"O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;RC;;;$sid)\")".to_owned(),
        "$null = [System.IO.FileSystemAclExtensions]::CreateDirectory($sd, $tmp); try { [System.IO.Directory]::Move($tmp, $dir) } catch { Remove-Item -LiteralPath $tmp; throw 'staging folder already exists: nothing was run' }; $acl = Get-Acl -LiteralPath $dir".to_owned(),
        "if ($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne 'S-1-5-32-544' -or $acl.GetSecurityDescriptorSddlForm('Access') -ne \"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;RC;;;$sid)\") { throw 'staging folder protection mismatch: nothing was run' }".to_owned(),
        "Copy-Item -LiteralPath $bundle -Destination (Join-Path $dir 'bundle.tar')".to_owned(),
        "if ((Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $dir 'bundle.tar')).Hash -cne $sha) { Remove-Item -LiteralPath $dir -Recurse -Force; throw 'bundle hash mismatch: nothing was run' }".to_owned(),
        "$b = New-Item -ItemType Directory -Path (Join-Path $dir 'bundle'); & \"$env:SystemRoot\\System32\\tar.exe\" -xf (Join-Path $dir 'bundle.tar') -C $b.FullName; if ($LASTEXITCODE) { throw 'extraction failed' }".to_owned(),
        "& (Join-Path $b.FullName 'step.ps1') -Staging $dir -ReaderSid $sid; \"exit code: $LASTEXITCODE; results: $(Join-Path $dir 'results')\" }".to_owned(),
    ]
    .join("\n");
    if !text.is_ascii() || text.lines().count() > 12 {
        return Err("internal error: the bootstrap must be ASCII and at most 12 lines".to_owned());
    }
    Ok(text)
}

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = crate::gitcmd::git(repo)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn pwsh(script: &str) -> Result<String, String> {
    let out = crate::powershell::shell_command("pwsh.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
        ])
        .arg("-EncodedCommand")
        .arg(encoded_command(script))
        .output()
        .map_err(|e| format!("cannot run pwsh: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err("pwsh failed".to_owned())
    }
}

/// One `--payload <file>=<sha256>` argument: the file and the audited SHA-256 it must have.
pub fn parse_payload(arg: &str) -> Result<(PathBuf, String), String> {
    let (file, sha) = arg
        .rsplit_once('=')
        .ok_or_else(|| format!("--payload needs <file>=<sha256>, got {arg:?}"))?;
    let sha = sha.to_ascii_uppercase();
    if !valid_sha256(&sha) {
        return Err(format!(
            "--payload {file}: the SHA-256 must be 64 hexadecimal digits"
        ));
    }
    Ok((PathBuf::from(file), sha))
}

/// The STAGE.txt manifest: step, commit, then one `SHA256  name` line per member.
pub fn manifest(step: &str, commit: &str, members: &[(String, Vec<u8>)]) -> String {
    let mut text = format!("step: {step}\ncommit: {commit}\n");
    for (name, data) in members {
        text.push_str(&format!("{}  {name}\n", hex(&sha256(data))));
    }
    text
}

struct Bundle {
    path: PathBuf,
    sha256: String,
    reader_sid: String,
    listing: String,
}

/// The reader SID: the signed-in user of this non-elevated session. An elevated session (under Administrator
/// protection a separate system-managed account) is refused rather than printed (AGENTS.md section 6).
fn reader_sid() -> Result<String, String> {
    pwsh(
        "$i = [System.Security.Principal.WindowsIdentity]::GetCurrent(); if ((New-Object System.Security.Principal.WindowsPrincipal($i)).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'elevated' }; $i.User.Value",
    )
    .map_err(|_| {
        "cannot read the reader SID: run cargo xtask stage from the user's own non-elevated session".to_owned()
    })
}

fn build(repo: &Path, step: &str, payload: &[(PathBuf, String)]) -> Result<Bundle, String> {
    // W2S-F01: an elevated session is refused before anything is read (no payload check runs a binary, DEC-169).
    let reader_sid = reader_sid()?;
    let step_path = format!("scripts/admin/steps/{step}.ps1");
    git(repo, &["ls-files", "--error-unmatch", &step_path])
        .map_err(|_| format!("{step_path} is not committed"))?;
    if !git(repo, &["status", "--porcelain", "--", "scripts/admin"])?.is_empty() {
        return Err(
            "scripts/admin has uncommitted changes: stage only audited, committed scripts"
                .to_owned(),
        );
    }
    let commit = String::from_utf8_lossy(&git(repo, &["rev-parse", "HEAD"])?)
        .trim()
        .to_owned();
    let mut members: Vec<(String, Vec<u8>)> = vec![
        (
            "step.ps1".to_owned(),
            git(repo, &["show", &format!("HEAD:{step_path}")])?,
        ),
        (
            "PerfyAdmin.psm1".to_owned(),
            git(repo, &["show", "HEAD:scripts/admin/PerfyAdmin.psm1"])?,
        ),
    ];
    for (file, expected) in payload {
        let base = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{} has no file name", file.display()))?;
        let name = format!("payload/{base}");
        if !crate::ustar::valid_name(&name) || members.iter().any(|(n, _)| *n == name) {
            return Err(format!("payload name {base:?} is invalid or repeated"));
        }
        let data = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let actual = hex(&sha256(&data));
        if actual != *expected {
            return Err(format!(
                "{} does not have the audited SHA-256 (expected {expected}, found {actual})",
                file.display()
            ));
        }
        // An MSI (by name or by the compound-file signature) only with the lint record of that exact file
        // from this commit (D-F01, C1-F05): the hash typed on the command line alone does not bind it to the
        // audited build.
        // The record itself travels with the package (`payload/<package>.lint.json`, listed in STAGE.txt): the
        // install step checks the installed files against its payload hashes.
        let mut record_member = None;
        if base.to_ascii_lowercase().ends_with(".msi")
            || data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
        {
            let record = std::fs::read_to_string(crate::msirecord::path_for(repo, &base)).ok();
            let problems = crate::msirecord::stage_problems(record.as_deref(), &actual, &commit);
            if !problems.is_empty() {
                return Err(format!("{base}: {}", problems.join("; ")));
            }
            record_member = record.map(|r| (format!("{name}.lint.json"), r.into_bytes()));
        }
        if data.starts_with(b"MZ") {
            // The same checks as `cargo xtask hardening`: flags, per-binary DLL list, manifest (SG1-F03), and for an
            // elevated test binary the record of its hardening build at this commit and the name check of the
            // committed source (DEC-169; nothing is run, W2S-F01, W2S-F07).
            let problems = crate::hardening::staged_payload_problems(repo, &commit, &base, &data);
            if !problems.is_empty() {
                return Err(format!("{base}: {}", problems.join("; ")));
            }
        }
        members.push((name, data));
        if let Some((record_name, record)) = record_member {
            if !crate::ustar::valid_name(&record_name)
                || members.iter().any(|(n, _)| *n == record_name)
            {
                return Err(format!(
                    "payload name {record_name:?} is invalid or repeated"
                ));
            }
            members.push((record_name, record));
        }
    }
    let listing = manifest(step, &commit, &members);
    members.push(("STAGE.txt".to_owned(), listing.clone().into_bytes()));
    let refs: Vec<(&str, &[u8])> = members
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let tar = crate::ustar::archive(&refs)?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let dir = repo.join("target").join("stage");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{step}-{}.tar", utc_stamp(secs)));
    // A new file only: an archive planted under the predictable name is never reused.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(&tar)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Bundle {
        path,
        sha256: hex(&sha256(&tar)),
        reader_sid,
        listing,
    })
}

pub fn run(args: &[String]) -> bool {
    let Some(step) = args.first() else {
        eprintln!("usage: cargo xtask stage <step> [--payload <file>=<sha256>]...");
        return false;
    };
    if !step.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        eprintln!("stage: step names use letters, digits and '-' only");
        return false;
    }
    let mut payload = Vec::new();
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        let parsed = match (a.as_str(), rest.next()) {
            ("--payload", Some(spec)) => parse_payload(spec),
            _ => Err(format!("unexpected argument {a:?}")),
        };
        match parsed {
            Ok(p) => payload.push(p),
            Err(e) => {
                eprintln!("stage: {e}");
                return false;
            }
        }
    }
    let bundle = match build(&crate::repo_root(), step, &payload) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("stage: {e}");
            return false;
        }
    };
    match bootstrap(&bundle.path, &bundle.sha256, &bundle.reader_sid) {
        Ok(text) => {
            println!(
                "bundle: {}\nsha256: {}\n\nSTAGE.txt:\n{}",
                bundle.path.display(),
                bundle.sha256,
                bundle.listing
            );
            println!("Paste into an elevated PowerShell 7 window (pwsh -NoProfile):\n");
            println!("{text}");
            true
        }
        Err(e) => {
            eprintln!("stage: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";

    #[test]
    fn utc_stamp_matches_known_dates() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(951_782_400), "20000229T000000Z");
        assert_eq!(utc_stamp(1_791_072_000), "20261004T000000Z");
        assert_eq!(utc_stamp(1_791_072_000 + 3661), "20261004T010101Z");
    }

    #[test]
    fn bootstrap_is_short_ascii_and_carries_the_inputs() {
        let text = bootstrap(
            Path::new(r"X:\repo\target\stage\selftest-1.tar"),
            SHA,
            "S-1-5-21-1-2-3-1001",
        )
        .expect("valid inputs");
        assert!(text.lines().count() <= 12, "{}", text.lines().count());
        assert!(text.is_ascii());
        assert!(text.contains(SHA));
        assert!(text.contains("S-1-5-21-1-2-3-1001"));
        assert!(text.contains(r"X:\repo\target\stage\selftest-1.tar"));
        assert!(text.contains("Get-FileHash"));
        assert!(text.starts_with(
            "& { $ErrorActionPreference = 'Stop'; $global:PSModuleAutoLoadingPreference = 'None';"
        ));
        assert!(text.ends_with(" }"));
    }

    /// Regression (SG1-F08, SG1A-F14): the bootstrap refuses to run unless the window is PowerShell 7
    /// started with -NoProfile as its first argument, before it imports anything.
    #[test]
    fn bootstrap_requires_pwsh_started_with_no_profile() {
        let text = bootstrap(Path::new(r"X:\b.tar"), SHA, "S-1-5-21-1-2-3-1001").expect("valid");
        let first = text.lines().next().expect("first line");
        assert!(
            first.contains("$PSVersionTable.PSEdition -ne 'Core'"),
            "{first}"
        );
        assert!(
            first.contains("$a.Count -lt 2 -or $a[1] -ne '-NoProfile'"),
            "{first}"
        );
        assert!(
            !first.contains("Import-Module"),
            "the check comes before any import"
        );
    }

    /// Regression (BC-294): pasted into a window that is not elevated, the bootstrap stops at its second line with
    /// its own message, before it imports or creates anything (it failed at the folder creation with "This
    /// security ID may not be assigned as the owner"). Runs the first two lines only, in a non-elevated pwsh
    /// started as the bootstrap requires: nothing past the check exists to run.
    #[test]
    fn bootstrap_refuses_a_window_that_is_not_elevated() {
        let text = bootstrap(Path::new(r"X:\b.tar"), SHA, "S-1-5-21-1-2-3-1001").expect("valid");
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[1].contains("[Security.Principal.WindowsBuiltInRole]::Administrator"),
            "{}",
            lines[1]
        );
        assert!(
            !lines[..2].iter().any(|l| l.contains("Import-Module")),
            "the check comes before any import"
        );
        let head = format!("{}\n{}\n'past the check' }}", lines[0], lines[1]);
        let out = crate::powershell::shell_command("pwsh.exe")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
            .arg(encoded_command(&head))
            .output()
            .expect("pwsh runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stdout.contains("past the check"), "{stdout}");
        assert!(
            stderr.contains(
                "not elevated: start pwsh -NoProfile with Run as administrator: nothing was run"
            ),
            "{stderr}"
        );
    }

    /// Regression (SG1-F07): the staging folder is created under a random name with its descriptor and
    /// renamed to the staging name; the rename refuses an existing folder, file or junction.
    #[test]
    fn bootstrap_creates_the_staging_folder_by_rename() {
        let text = bootstrap(Path::new(r"X:\b.tar"), SHA, "S-1-5-21-1-2-3-1001").expect("valid");
        assert!(text.contains("CreateDirectory($sd, $tmp)"));
        assert!(text.contains("[System.IO.Directory]::Move($tmp, $dir)"));
        assert!(!text.contains("CreateDirectory($sd, $dir)"));
        assert!(text.contains("staging folder already exists"));
    }

    /// Regression (R474-F3): the staging folder's stamp is written in the invariant culture. Under th-TH and ar-SA
    /// (Buddhist and Umm al-Qura calendars) the culture's own format writes another year, which the test checks so
    /// that the culture is known to have taken effect; the bootstrap's own expression, run under the same culture,
    /// writes the Gregorian UTC time that `utc_stamp` writes. Before, it wrote 2569 (th-TH) or 1448 (ar-SA).
    #[test]
    fn bootstrap_stamps_the_staging_folder_in_the_invariant_culture() {
        let text = bootstrap(Path::new(r"X:\b.tar"), SHA, "S-1-5-21-1-2-3-1001").expect("valid");
        let line = text
            .lines()
            .find(|l| l.starts_with("$dir = "))
            .expect("the staging folder line");
        let start = line.find("' -f ").expect("the format operator") + "' -f ".len();
        let end = line
            .find(", [guid]::NewGuid()")
            .expect("the random part of the name");
        let stamp = &line[start..end];
        let now = || {
            utc_stamp(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("after 1970")
                    .as_secs(),
            )
        };
        for culture in ["th-TH", "ar-SA"] {
            let script = format!(
                "[System.Globalization.CultureInfo]::CurrentCulture = [System.Globalization.CultureInfo]::GetCultureInfo('{culture}'); [DateTime]::UtcNow.ToString('yyyy'); {stamp}"
            );
            let before = now();
            let out = crate::powershell::shell_command("pwsh.exe")
                .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
                .arg(encoded_command(&script))
                .output()
                .expect("pwsh runs");
            let after = now();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "{culture}: {stdout} {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = stdout.lines().map(str::trim).collect();
            assert_eq!(lines.len(), 2, "{culture}: {stdout}");
            assert_ne!(
                lines[0],
                &before[..4],
                "{culture}: the culture's own calendar was expected to write another year"
            );
            assert!(
                before.as_str() <= lines[1] && lines[1] <= after.as_str(),
                "{culture}: the stamp {} is not between {before} and {after}",
                lines[1]
            );
        }
    }

    /// The bootstrap parses as exactly one statement in PowerShell 7, so a `throw` on any line stops every
    /// later line however the console feeds the pasted lines (parse only: nothing is run).
    #[test]
    fn bootstrap_parses_as_one_statement() {
        let text = bootstrap(
            Path::new(r"X:\repo\target\stage\selftest-1.tar"),
            SHA,
            "S-1-5-21-1-2-3-1001",
        )
        .expect("valid");
        let script = "$e = $null; $t = $null; $ast = [System.Management.Automation.Language.Parser]::ParseInput($env:PERFY_BOOTSTRAP, [ref]$t, [ref]$e); '{0} {1}' -f $e.Count, $ast.EndBlock.Statements.Count";
        let out = crate::powershell::shell_command("pwsh.exe")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
            .arg(encoded_command(script))
            .env("PERFY_BOOTSTRAP", &text)
            .output()
            .expect("pwsh runs");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0 1");
    }

    /// Regression (SG0 review R-07): nothing that could end a PowerShell single-quoted string or inject
    /// code reaches the bootstrap.
    #[test]
    fn bootstrap_refuses_unsafe_inputs() {
        let sid = "S-1-5-21-1-2-3-1001";
        for path in [
            r"X:\it's\b.tar",
            "X:\\it\u{2019}s\\b.tar",
            r"\\server\share\b.tar",
            "b.tar",
        ] {
            assert!(bootstrap(Path::new(path), SHA, sid).is_err(), "{path:?}");
        }
        let path = Path::new(r"X:\repo\b.tar");
        for sha in ["AA' + 'x", &SHA.to_ascii_lowercase(), &SHA[1..]] {
            assert!(bootstrap(path, sha, sid).is_err(), "{sha:?}");
        }
        for bad_sid in [
            "S-1-5-21-1-2-3-1001)(A;;FA;;;WD",
            "S-1-5-18",
            "S-1-5-21-1-2-3-1001\n",
            "S-1-5-21-1-2-3-\u{661}",
            "S-1-12-1-1-2-3",
            "S-1-12-2-1-2-3-4",
        ] {
            assert!(bootstrap(path, SHA, bad_sid).is_err(), "{bad_sid:?}");
        }
        // Item 211 (D-08): a Microsoft Entra ID account can be the reader of a staged step.
        let entra = "S-1-12-1-1111111111-2222222222-3333333333-4294967295";
        assert!(bootstrap(path, SHA, entra).expect("valid").contains(entra));
    }

    #[test]
    fn payload_arguments_need_an_audited_hash() {
        let (file, sha) =
            parse_payload(&format!(r"X:\t\perfy.exe={}", SHA.to_ascii_lowercase())).expect("valid");
        assert_eq!(file, PathBuf::from(r"X:\t\perfy.exe"));
        assert_eq!(sha, SHA);
        assert!(parse_payload(r"X:\t\perfy.exe").is_err());
        assert!(parse_payload(r"X:\t\perfy.exe=1234").is_err());
    }

    #[test]
    fn the_manifest_lists_every_member_with_its_hash() {
        let members = vec![
            ("step.ps1".to_owned(), b"abc".to_vec()),
            ("payload/x.exe".to_owned(), Vec::new()),
        ];
        assert_eq!(
            manifest("selftest", "0123abc", &members),
            "step: selftest\ncommit: 0123abc\n\
             BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD  step.ps1\n\
             E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855  payload/x.exe\n"
        );
    }
}
