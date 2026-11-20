//! The pinned PresentMon console executable (M8.1, DEC-95): the one third-party executable Perfy bundles. It
//! is never committed and never downloaded at run time: `cargo xtask tools presentmon-fetch` downloads it once
//! into `%LOCALAPPDATA%\Perfy-tools\presentmon-<release>\` (outside the repository, like the WiX tool), and
//! `cargo xtask msi` takes it from there only after [`verified_presentmon`] passed.
//!
//! The pin (docs/security/dependencies.md section 11.1, docs/security/tools.md): the GitHub release asset of
//! `GameTechDev/PresentMon` tag `v2.6.0` (commit [`TAG_COMMIT`]), its size and SHA-256 (equal to the digest
//! GitHub publishes for the asset), its Authenticode signature (status Valid, leaf signer [`SIGNER`], certificate
//! thumbprint [`SIGNER_THUMBPRINT`]). The file carries no version resource (no `VS_VERSIONINFO`): the release
//! is bound to the file by the SHA-256, and the collector's verifier requires the resource to stay absent.
//!
//! The collector holds the same pin (`perfy_collect::frametiming::pin`); [`tests`] checks that both agree.

use crate::sha256::{hex, sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The release (git tag `v2.6.0`).
pub const RELEASE: &str = "2.6.0";
/// The commit the tag points to.
pub const TAG_COMMIT: &str = "e13fce6acdb55a808fd8318175a56863e532d95f";
/// The asset name, which is also the installed file name (`C:\Program Files\Perfy\<FILE_NAME>`).
pub const FILE_NAME: &str = "PresentMon-2.6.0-x64.exe";
pub const URL: &str =
    "https://github.com/GameTechDev/PresentMon/releases/download/v2.6.0/PresentMon-2.6.0-x64.exe";
pub const SIZE: u64 = 980_320;
/// SHA-256 of the executable, lower-case hex (the GitHub asset digest).
pub const SHA256: &str = "b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af";
/// The leaf signer's simple display name, as `WinVerifyTrust` provider data and `Get-AuthenticodeSignature`
/// report it.
pub const SIGNER: &str = "Intel Corporation";
/// SHA-1 thumbprint of the leaf signing certificate (`CN=Intel Corporation, O=Intel Corporation,
/// S=California, C=US`, issued by Sectigo Public Code Signing CA R36, valid 2026-08-01 to 2027-08-01; the
/// signature carries a Sectigo timestamp, so it stays valid after the certificate expires). 2.5.1 was signed
/// with the previous certificate, `4B923D748E9EBE27252FDBA244342C1888A2D23E` (valid 2025-08-10 to 2026-08-10);
/// the renewal was accepted on 2026-11-19 (docs/security/dependencies.md section 11.1).
pub const SIGNER_THUMBPRINT: &str = "BF07AF4995EFFDB3CAA3466D6AB616136A1762CC";
/// The MIT licence text of the release (`LICENSE.txt` at [`TAG_COMMIT`]), committed and installed next to the
/// executable.
pub const LICENCE_PATH: &str = "installer/third-party/PresentMon-LICENSE.txt";
pub const LICENCE_SHA256: &str = "4c949341b1893c8c6ad82f7fb4eedf622cd1fd9c22a9af8f19b2dac19d1947b6";

const SYSTEM32: &str = r"C:\Windows\System32";
const POWERSHELL: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";

/// `%LOCALAPPDATA%\Perfy-tools\presentmon-<release>`.
pub fn home() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    let local = PathBuf::from(local);
    if !local.is_absolute() {
        return Err("LOCALAPPDATA is not an absolute path".to_owned());
    }
    Ok(local
        .join("Perfy-tools")
        .join(format!("presentmon-{RELEASE}")))
}

/// Problems of `bytes` against the pinned size and SHA-256.
pub fn content_problems(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if bytes.len() as u64 != SIZE {
        out.push(format!("{} bytes, pinned {SIZE}", bytes.len()));
    }
    let digest = hex(&sha256(bytes));
    if !digest.eq_ignore_ascii_case(SHA256) {
        out.push(format!("SHA-256 {digest} differs from the pin {SHA256}"));
    }
    out
}

/// Problems of the signature report printed by [`SIGNATURE_SCRIPT`] (`status=`, `thumbprint=`, `subject=`
/// lines).
pub fn signature_problems(report: &str) -> Vec<String> {
    let field = |name: &str| {
        report.lines().find_map(|l| {
            l.trim()
                .strip_prefix(name)
                .and_then(|r| r.strip_prefix('='))
                .map(str::trim)
        })
    };
    let mut out = Vec::new();
    if field("status") != Some("Valid") {
        out.push(format!(
            "Authenticode status {:?}, expected Valid",
            field("status").unwrap_or("")
        ));
    }
    if !field("thumbprint").is_some_and(|t| t.eq_ignore_ascii_case(SIGNER_THUMBPRINT)) {
        out.push(format!(
            "signer thumbprint {:?}, expected {SIGNER_THUMBPRINT}",
            field("thumbprint").unwrap_or("")
        ));
    }
    let cn = format!("CN={SIGNER},");
    if !field("subject").is_some_and(|s| s.starts_with(&cn)) {
        out.push(format!(
            "signer subject {:?}, expected {cn}...",
            field("subject").unwrap_or("")
        ));
    }
    out
}

/// Prints the Authenticode status, leaf thumbprint and subject of the file named by `PERFY_PM_FILE` (the path is
/// passed through the environment, never through the command text).
const SIGNATURE_SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
$s = Get-AuthenticodeSignature -LiteralPath $env:PERFY_PM_FILE; \
'status=' + $s.Status; \
'thumbprint=' + $s.SignerCertificate.Thumbprint; \
'subject=' + $s.SignerCertificate.Subject";

/// The Authenticode check through Windows PowerShell 5.1 (System32), offline as far as the cached chain allows.
fn signature_report(file: &Path) -> Result<String, String> {
    let out = crate::powershell::shell_command(POWERSHELL)
        .env("PERFY_PM_FILE", file)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Restricted",
            "-Command",
            SIGNATURE_SCRIPT,
        ])
        .output()
        .map_err(|e| format!("cannot run {POWERSHELL}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Get-AuthenticodeSignature failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Verifies `file` against the pin (size, SHA-256, signature) and returns its bytes.
pub fn verify_file(file: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", file.display()));
    }
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut problems = content_problems(&bytes);
    if problems.is_empty() {
        problems.extend(signature_problems(&signature_report(file)?));
    }
    if problems.is_empty() {
        Ok(bytes)
    } else {
        Err(format!(
            "{} fails the PresentMon pin (docs/security/tools.md):\n  {}",
            file.display(),
            problems.join("\n  ")
        ))
    }
}

/// The pinned executable in [`home`], verified; called before every use (`cargo xtask msi`).
pub fn verified_presentmon() -> Result<PathBuf, String> {
    let file = home()?.join(FILE_NAME);
    verify_file(&file).map(|_| file)
}

fn fetch() -> Result<(), String> {
    let home = home()?;
    if home.exists() {
        return Err(format!(
            "{} exists; remove it first to fetch again",
            home.display()
        ));
    }
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let part = home.join(format!("{FILE_NAME}.part"));
    let status = Command::new(format!(r"{SYSTEM32}\curl.exe"))
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--user-agent",
            "perfy-dev",
            "--output",
        ])
        .arg(&part)
        .arg(URL)
        .status()
        .map_err(|e| format!("cannot run curl.exe: {e}"))?;
    if !status.success() {
        return Err("download failed".to_owned());
    }
    let bytes = std::fs::read(&part).map_err(|e| e.to_string())?;
    let problems = content_problems(&bytes);
    if !problems.is_empty() {
        let _ = std::fs::remove_file(&part);
        return Err(problems.join("; "));
    }
    let file = home.join(FILE_NAME);
    std::fs::rename(&part, &file).map_err(|e| e.to_string())?;
    if let Err(e) = verify_file(&file) {
        let _ = std::fs::remove_file(&file);
        return Err(e);
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("presentmon-verify") => verified_presentmon().map(|f| {
            println!(
                "tools: PresentMon {RELEASE} (tag commit {TAG_COMMIT}) ok (SHA-256 {SHA256}, signer {SIGNER} {SIGNER_THUMBPRINT}): {}",
                f.display()
            );
        }),
        Some("presentmon-fetch") => fetch().map(|()| {
            println!("tools: PresentMon {RELEASE} fetched and verified");
        }),
        _ => Err("usage: cargo xtask tools presentmon-verify | presentmon-fetch".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_collector_holds_the_same_pin() {
        let pin = std::fs::read_to_string(
            crate::repo_root().join("crates/perfy-collect/src/frametiming/pin.rs"),
        )
        .expect("the collector's pin module");
        for needle in [FILE_NAME, SHA256, SIGNER, RELEASE] {
            assert!(pin.contains(needle), "the collector pin lacks {needle}");
        }
    }

    #[test]
    fn the_pinned_strings_are_well_formed() {
        assert_eq!(SHA256.len(), 64);
        assert!(
            SHA256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(LICENCE_SHA256.len(), 64);
        assert_eq!(SIGNER_THUMBPRINT.len(), 40);
        assert!(URL.ends_with(&format!("/v{RELEASE}/{FILE_NAME}")));
        assert_eq!(TAG_COMMIT.len(), 40);
    }

    #[test]
    fn content_of_another_size_or_hash_is_refused() {
        assert_eq!(content_problems(b"MZ").len(), 2);
    }

    #[test]
    fn a_valid_report_with_the_pinned_signer_passes() {
        let report = format!(
            "status=Valid\r\nthumbprint={SIGNER_THUMBPRINT}\r\nsubject=CN=Intel Corporation, O=Intel Corporation, S=California, C=US\r\n"
        );
        assert!(signature_problems(&report).is_empty());
    }

    #[test]
    fn unsigned_foreign_or_mislabelled_signatures_are_refused() {
        let ok_subject = "subject=CN=Intel Corporation, O=Intel Corporation";
        for report in [
            "status=NotSigned\nthumbprint=\nsubject=".to_owned(),
            format!("status=HashMismatch\nthumbprint={SIGNER_THUMBPRINT}\n{ok_subject}"),
            format!("status=Valid\nthumbprint={}\n{ok_subject}", "0".repeat(40)),
            format!(
                "status=Valid\nthumbprint={SIGNER_THUMBPRINT}\nsubject=CN=Intel Corporation Fake, O=X"
            ),
            String::new(),
        ] {
            assert!(!signature_problems(&report).is_empty(), "{report:?}");
        }
    }

    #[test]
    fn the_certificate_of_the_previous_release_is_refused() {
        // 2.5.1's leaf certificate (expired 2026-08-10): the build accepts only the pinned one.
        let report = "status=Valid\nthumbprint=4B923D748E9EBE27252FDBA244342C1888A2D23E\n\
                      subject=CN=Intel Corporation, O=Intel Corporation, S=California, C=US";
        assert!(!signature_problems(report).is_empty());
    }

    /// Every `PresentMon-<version>-x64.exe` named in `text` (any case; a regular expression's `\.` read as `.`).
    fn named_executables(text: &str) -> Vec<String> {
        let text = text.to_ascii_lowercase().replace("\\.", ".");
        let mut out = Vec::new();
        for (at, _) in text.match_indices("presentmon-") {
            let rest = &text[at + "presentmon-".len()..];
            let version = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            if version > 0 && rest[version..].starts_with("-x64.exe") {
                out.push(
                    text[at..at + "presentmon-".len() + version + "-x64.exe".len()].to_owned(),
                );
            }
        }
        out
    }

    fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("readable folder") {
            let path = entry.expect("folder entry").path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if name != "target" && !name.starts_with('.') {
                    collect_files(&path, out);
                }
            } else if ["rs", "ps1", "psm1", "wxs", "txt", "toml"]
                .iter()
                .any(|e| path.extension().is_some_and(|x| x == *e))
            {
                out.push(path);
            }
        }
    }

    /// Regression (item 357): the code, installer, lint and admin scripts name only the pinned executable. Copies
    /// of the name outside the two pins (the admin module's expected files and child command line, the MSI lint,
    /// the installer source, tests) are otherwise found late: a stale one in `PerfyAdmin.psm1` fails only in a
    /// staged elevated run. Documents keep older names as history and are not scanned.
    #[test]
    fn code_and_scripts_name_only_the_pinned_executable() {
        // Built at run time, so that this file names only the pinned executable itself.
        let (escaped, plain) = (r"3\.4\.5", "1.2");
        let sample = format!(
            r#"x "PresentMon-{escaped}-x64\.exe" PRESENTMON-{plain}-X64.EXE presentmon-x64.exe"#
        );
        assert_eq!(
            named_executables(&sample),
            [
                format!("presentmon-{}-x64.exe", "3.4.5"),
                format!("presentmon-{plain}-x64.exe")
            ]
        );
        let root = crate::repo_root();
        let mut files = Vec::new();
        for dir in ["crates", "installer", "scripts", "xtask"] {
            collect_files(&root.join(dir), &mut files);
        }
        assert!(files.len() > 100, "{} files", files.len());
        let pinned = FILE_NAME.to_ascii_lowercase();
        let stale: Vec<String> = files
            .iter()
            .filter_map(|f| {
                let text = std::fs::read_to_string(f).ok()?;
                let names: Vec<String> = named_executables(&text)
                    .into_iter()
                    .filter(|n| *n != pinned)
                    .collect();
                (!names.is_empty()).then(|| format!("{}: {}", f.display(), names.join(", ")))
            })
            .collect();
        assert!(
            stale.is_empty(),
            "names other than {FILE_NAME}:\n{}",
            stale.join("\n")
        );
    }
}
