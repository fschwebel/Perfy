//! The pinned PawnIO modules (M9.1, DEC-33): the official signed module release that the broker's PawnIO helper
//! loads into the user-installed PawnIO 2.2.0 driver. The modules are never committed and never downloaded at run
//! time: `cargo xtask tools pawnio-modules-fetch` downloads the release archive once into
//! `%LOCALAPPDATA%\Perfy-tools\pawnio-modules-<release>\` (outside the repository, like PresentMon), checks the
//! archive digest, extracts the three modules Perfy uses and the licence text with System32 `tar.exe`, and checks
//! each file against its pin; `cargo xtask tools pawnio-modules-verify` repeats the per-file check before every use.
//!
//! The pin (docs/security/dependencies.md section 11.2, docs/security/tools.md): the GitHub release asset
//! `release_0_2_11.zip` of `namazso/PawnIO.Modules` tag `0.2.11` (commit [`TAG_COMMIT`]), its size and SHA-256
//! (equal to the digest GitHub publishes for the asset), and the size and SHA-256 of each extracted file. The
//! modules carry PawnIO's own signature, which only the driver checks; Perfy binds them by the SHA-256.
//!
//! The broker holds the same module pins (`perfy-broker` `broker::pins::PAWNIO`); [`tests`] checks that both agree.

use crate::sha256::{hex, sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The release (git tag `0.2.11`).
pub const RELEASE: &str = "0.2.11";
/// The commit the tag points to.
pub const TAG_COMMIT: &str = "52a7e536dff3e53c96917a28caac5e0fa6510696";
/// The release asset.
pub const ARCHIVE: &str = "release_0_2_11.zip";
pub const URL: &str =
    "https://github.com/namazso/PawnIO.Modules/releases/download/0.2.11/release_0_2_11.zip";
pub const ARCHIVE_SIZE: u64 = 69_582;
/// SHA-256 of the archive, lower-case hex (the GitHub asset digest).
pub const ARCHIVE_SHA256: &str = "43608cb89bc84247fef1368a139013f7d043e17db6d6c8dfc9b46bf0905a81f4";

/// The extracted files Perfy uses: (file name, size, SHA-256 lower-case hex). The three modules, then the
/// LGPL-2.1 text of the release (`COPYING`).
pub const FILES: [(&str, u64, &str); 4] = [
    (
        "LpcIO.bin",
        18_076,
        "b3896a1cab0d808fca31fe2ebcae045d59dac690da87b17c858bb8da357eb45e",
    ),
    (
        "AMDFamily17.bin",
        10_652,
        "dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91",
    ),
    (
        "SmbusPIIX4.bin",
        42_404,
        "91f9b4b1c39e3d399ce48477a89d8f6bd3e58a2241064a4daec3a1513dff56e5",
    ),
    (
        "COPYING",
        27_032,
        "1e7e6bae5a5bde32f1ae5a7c37a082d1ab03cf89354f7f936ac40be9e39a6531",
    ),
];

/// The IntelMSR module (cpu-support.md §4.4): on the broker's allow-list for seven MSR reads, with no pin yet (the
/// CP.2 gate takes its size and SHA-256 from the official release file), so it is not in [`FILES`].
pub const INTEL_MSR_MODULE: &str = "IntelMSR.bin";

/// The file names that never enter the repository (`cargo xtask licence` refuses them by name): the pinned modules
/// and IntelMSR, refused before its pin exists (N3B-F11). Their licence text travels with them: the release's own
/// `COPYING` (CRLF, with form feeds), pinned above and installed next to the modules unchanged, so it is not
/// committed either.
pub const NEVER_COMMITTED: [&str; 4] = [FILES[0].0, FILES[1].0, FILES[2].0, INTEL_MSR_MODULE];

const SYSTEM32: &str = r"C:\Windows\System32";

/// `%LOCALAPPDATA%\Perfy-tools\pawnio-modules-<release>`.
pub fn home() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    let local = PathBuf::from(local);
    if !local.is_absolute() {
        return Err("LOCALAPPDATA is not an absolute path".to_owned());
    }
    Ok(local
        .join("Perfy-tools")
        .join(format!("pawnio-modules-{RELEASE}")))
}

/// Problems of `bytes` against a pinned size and SHA-256.
pub fn content_problems(name: &str, bytes: &[u8], size: u64, want: &str) -> Vec<String> {
    let mut out = Vec::new();
    if bytes.len() as u64 != size {
        out.push(format!("{name}: {} bytes, pinned {size}", bytes.len()));
    }
    let digest = hex(&sha256(bytes));
    if !digest.eq_ignore_ascii_case(want) {
        out.push(format!(
            "{name}: SHA-256 {digest} differs from the pin {want}"
        ));
    }
    out
}

/// Reads a regular file (no reparse point) and checks it against its pin.
fn verify_file(file: &Path, size: u64, want: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", file.display()));
    }
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let name = file
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let problems = content_problems(&name, &bytes, size, want);
    if problems.is_empty() {
        Ok(bytes)
    } else {
        Err(problems.join("; "))
    }
}

/// The pinned files in [`home`], each verified; the folder holds nothing else. Returns the folder.
pub fn verified_modules() -> Result<PathBuf, String> {
    let home = home()?;
    let mut found: Vec<String> = std::fs::read_dir(&home)
        .map_err(|e| format!("{}: {e}", home.display()))?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    found.sort_unstable();
    let mut want: Vec<String> = FILES.iter().map(|(n, _, _)| (*n).to_owned()).collect();
    want.sort_unstable();
    if found != want {
        return Err(format!(
            "{} holds {found:?}, expected exactly {want:?}",
            home.display()
        ));
    }
    for (name, size, sha) in FILES {
        verify_file(&home.join(name), size, sha)?;
    }
    Ok(home)
}

fn fetch() -> Result<(), String> {
    let home = home()?;
    if home.exists() {
        return Err(format!(
            "{} exists; remove it first to fetch again",
            home.display()
        ));
    }
    let work = home.with_extension("part");
    if work.exists() {
        return Err(format!("{} exists; remove it first", work.display()));
    }
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let archive = work.join(ARCHIVE);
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
        .arg(&archive)
        .arg(URL)
        .status()
        .map_err(|e| format!("cannot run curl.exe: {e}"))?;
    if !status.success() {
        return Err("download failed".to_owned());
    }
    verify_file(&archive, ARCHIVE_SIZE, ARCHIVE_SHA256)?;
    let out = work.join("files");
    std::fs::create_dir(&out).map_err(|e| e.to_string())?;
    let mut tar = Command::new(format!(r"{SYSTEM32}\tar.exe"));
    tar.arg("-xf").arg(&archive).arg("-C").arg(&out);
    for (name, _, _) in FILES {
        tar.arg(name);
    }
    let status = tar
        .status()
        .map_err(|e| format!("cannot run tar.exe: {e}"))?;
    if !status.success() {
        return Err("extraction failed".to_owned());
    }
    for (name, size, sha) in FILES {
        verify_file(&out.join(name), size, sha)?;
    }
    std::fs::rename(&out, &home).map_err(|e| e.to_string())?;
    std::fs::remove_dir_all(&work).map_err(|e| e.to_string())?;
    verified_modules().map(|_| ())
}

pub fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("pawnio-modules-verify") => verified_modules().map(|d| {
            println!(
                "tools: PawnIO modules {RELEASE} (tag commit {TAG_COMMIT}) ok ({} files match their pins): {}",
                FILES.len(),
                d.display()
            );
        }),
        Some("pawnio-modules-fetch") => fetch().map(|()| {
            println!("tools: PawnIO modules {RELEASE} fetched and verified");
        }),
        _ => Err(
            "usage: cargo xtask tools pawnio-modules-verify | pawnio-modules-fetch".to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The broker's compiled module pins are the ones of this release (names, sizes and SHA-256).
    #[test]
    fn the_broker_holds_the_same_module_pins() {
        let pins = std::fs::read_to_string(
            crate::repo_root().join("crates/perfy-broker/src/broker/pins.rs"),
        )
        .expect("the broker's pin module");
        // SG5-F19: each file's size and hash must be in that file's own pin (from its `file:` line to the end
        // of its `ModulePin`), not merely somewhere in the module.
        let flat = pins.to_ascii_lowercase().replace('_', "");
        for (name, size, sha) in &FILES[..3] {
            let at = flat
                .find(&format!("file: \"{}\"", name.to_ascii_lowercase()))
                .unwrap_or_else(|| panic!("the broker pins lack {name}"));
            let pin = flat.get(at..).unwrap_or("");
            let pin = pin.get(..pin.find('}').unwrap_or(pin.len())).unwrap_or("");
            assert!(
                pin.contains(&format!("size: {size},")),
                "{name}: size {size} not in its pin"
            );
            assert!(
                pin.contains(&format!("sha256(\"{sha}\")")),
                "{name}: hash not in its pin"
            );
        }
        assert!(pins.contains(RELEASE));
    }

    #[test]
    fn the_pinned_strings_are_well_formed() {
        for sha in FILES.iter().map(|(_, _, s)| *s).chain([ARCHIVE_SHA256]) {
            assert_eq!(sha.len(), 64);
            assert!(
                sha.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            );
        }
        assert!(URL.ends_with(&format!("/{RELEASE}/{ARCHIVE}")));
        assert_eq!(TAG_COMMIT.len(), 40);
        assert_eq!(
            FILES[3].0, "COPYING",
            "the licence text travels with the modules"
        );
    }

    #[test]
    fn content_of_another_size_or_hash_is_refused() {
        assert_eq!(content_problems("x", b"\x00", 1, FILES[0].2).len(), 1);
        assert_eq!(content_problems("x", b"", 1, FILES[0].2).len(), 2);
    }
}
