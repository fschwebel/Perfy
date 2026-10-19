//! The VC runtime prerequisite of the package (DEC-86, SG2-F43): the collector, broker, agent and UI link the
//! Microsoft VC runtime dynamically, so the package refuses to install unless System32 holds
//! `vcruntime140.dll` of at least [`VCRUNTIME_MIN`]. Microsoft requires the installed redistributable to be at
//! least as new as the toolset that built the binaries, so `cargo xtask msi` reads the version of the build
//! toolset's own redistributable copy and fails when it is newer than the pin: the pin is then raised
//! deliberately, here and nowhere else (the WiX source and the MSI lint receive it from here).

use crate::pe::Pe;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A redistributable copy found: its path and file version.
pub type Found = (String, Option<[u16; 4]>);

/// The minimum `vcruntime140.dll` version (the VS v145 redistributable x64 copy of 2026-10-04).
pub const VCRUNTIME_MIN: [u16; 4] = [14, 51, 36247, 0];

/// `a.b.c.d`.
pub fn text(v: [u16; 4]) -> String {
    format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3])
}

/// The version just below `v`: the Signature table's MinVersion, which the engine compares exclusively
/// (verified in a non-installing session, architecture.md 7.10), so the search accepts `v` or newer.
pub fn just_below(v: [u16; 4]) -> Option<[u16; 4]> {
    let n = (u64::from(v[0]) << 48)
        | (u64::from(v[1]) << 32)
        | (u64::from(v[2]) << 16)
        | u64::from(v[3]);
    let m = n.checked_sub(1)?;
    Some([
        (m >> 48) as u16,
        (m >> 32) as u16,
        (m >> 16) as u16,
        m as u16,
    ])
}

/// Problems of the toolset's redistributable copies (`(path, version)`) against the pin: none found, an
/// unreadable version, or one newer than [`VCRUNTIME_MIN`].
pub fn redist_problems(found: &[Found]) -> Vec<String> {
    if found.is_empty() {
        return vec![
            "no VC redistributable vcruntime140.dll found under the build tools (VC\\Redist\\MSVC\\<version>\\x64)"
                .to_owned(),
        ];
    }
    let mut out = Vec::new();
    for (path, version) in found {
        match version {
            None => out.push(format!("{path}: no file version")),
            Some(v) if *v > VCRUNTIME_MIN => out.push(format!(
                "{path} is {}, newer than the pinned minimum {}: raise VCRUNTIME_MIN in xtask/src/vcredist.rs \
                 after review (the installed runtime must be at least as new as the build toolset)",
                text(*v),
                text(VCRUNTIME_MIN)
            )),
            Some(_) => {}
        }
    }
    out
}

/// The Visual Studio installation of the build tools, from vswhere at its fixed location.
fn vs_installation() -> Result<PathBuf, String> {
    let base = std::env::var_os("ProgramFiles(x86)").ok_or("ProgramFiles(x86) is not set")?;
    let vswhere = Path::new(&base)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    let out = Command::new(&vswhere)
        .args(["-latest", "-products", "*", "-property", "installationPath"])
        .output()
        .map_err(|e| format!("cannot run {}: {e}", vswhere.display()))?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || path.is_empty() {
        return Err("vswhere found no Visual Studio installation".to_owned());
    }
    Ok(PathBuf::from(path))
}

/// Every `VC\Redist\MSVC\<version>\x64\Microsoft.VC*.CRT\vcruntime140.dll` with its file version.
fn redist_copies(vs: &Path) -> Result<Vec<Found>, String> {
    let msvc = vs.join("VC").join("Redist").join("MSVC");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&msvc).map_err(|e| format!("{}: {e}", msvc.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // Version folders only (`14.51.36231`); `v145` and the like are aliases.
        if !name
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let x64 = entry.path().join("x64");
        let Ok(crts) = std::fs::read_dir(&x64) else {
            continue;
        };
        for crt in crts.flatten() {
            let crt_name = crt.file_name().to_string_lossy().into_owned();
            if !(crt_name.starts_with("Microsoft.VC") && crt_name.ends_with(".CRT")) {
                continue;
            }
            let dll = crt.path().join("vcruntime140.dll");
            if let Ok(bytes) = std::fs::read(&dll) {
                let version = Pe::parse(&bytes)
                    .ok()
                    .and_then(|pe| pe.file_version().ok().flatten());
                found.push((dll.display().to_string(), version));
            }
        }
    }
    Ok(found)
}

/// Checks the build toolset's redistributable against the pin; returns the pinned minimum as text.
pub fn check_toolset() -> Result<String, String> {
    let found = redist_copies(&vs_installation()?)?;
    let problems = redist_problems(&found);
    if !problems.is_empty() {
        return Err(problems.join("\n  "));
    }
    for (path, version) in &found {
        println!(
            "msi: toolset redistributable {path} {}",
            version.map(text).unwrap_or_default()
        );
    }
    Ok(text(VCRUNTIME_MIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_print_in_four_parts() {
        assert_eq!(text(VCRUNTIME_MIN), "14.51.36247.0");
        assert_eq!(text([1, 2, 3, 65535]), "1.2.3.65535");
    }

    #[test]
    fn the_search_minimum_is_just_below_the_pin() {
        assert_eq!(just_below([14, 51, 36247, 0]), Some([14, 51, 36246, 65535]));
        assert_eq!(just_below([14, 51, 36247, 5]), Some([14, 51, 36247, 4]));
        assert_eq!(just_below([1, 0, 0, 0]), Some([0, 65535, 65535, 65535]));
        assert_eq!(just_below([0, 0, 0, 0]), None);
    }

    /// SG2-F43: a toolset redistributable newer than the pin fails the build (the pin is raised on purpose);
    /// equal or older passes; nothing found or an unreadable version fails.
    #[test]
    fn a_toolset_newer_than_the_pin_fails() {
        let at = |v: [u16; 4]| vec![("x\\vcruntime140.dll".to_owned(), Some(v))];
        assert!(redist_problems(&at(VCRUNTIME_MIN)).is_empty());
        assert!(redist_problems(&at([14, 50, 40000, 0])).is_empty());
        let newer = redist_problems(&at([14, 51, 36247, 1]));
        assert!(
            newer[0].contains("newer than the pinned minimum"),
            "{newer:?}"
        );
        assert!(!redist_problems(&at([14, 52, 0, 0])).is_empty());
        assert!(!redist_problems(&[]).is_empty());
        assert!(!redist_problems(&[("y".to_owned(), None)]).is_empty());
    }

    /// The version resource of a System32 DLL reads as four parts (the reader the toolset check uses).
    #[test]
    fn a_system_dll_has_a_file_version() {
        let root = std::env::var_os("SystemRoot").expect("SystemRoot");
        let bytes = std::fs::read(Path::new(&root).join("System32").join("kernel32.dll"))
            .expect("kernel32");
        let v = Pe::parse(&bytes)
            .unwrap()
            .file_version()
            .unwrap()
            .expect("version");
        assert_eq!(v[0], 10, "{v:?}");
    }
}
