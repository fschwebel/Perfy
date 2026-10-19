//! Path remapping of the release builds (SG6D-F11, SG6-10): the release binaries must not carry the build account's
//! profile path. rustc writes source paths into panic locations: of the workspace (relative, as cargo passes them),
//! of registry crates (`<CARGO_HOME>\registry\src\...`) and of std code monomorphised in Perfy's crates, which rustc
//! maps back to the local rust-src under `<RUSTUP_HOME>`; and link.exe writes the absolute PDB path into the image.
//! `cargo xtask msi` and `cargo xtask hardening` therefore add, through `--config`, one `--remap-path-prefix` per
//! such root, computed from this process's environment at build time (never stored), and `/PDBALTPATH:%_PDB%`, so
//! the image names its PDB by file name only. Cargo joins this array with the `rustflags` of `.cargo/config.toml`
//! (a key set in several config sources is merged, arrays joined), so the hardening flags stay; the hardening
//! check (CFG, CETCOMPAT) and `leakcheck --artefacts` on the package prove both.

use std::path::Path;

/// The rustflags key of `.cargo/config.toml`; a `--config` value for another key would be ignored for this target.
pub const RUSTFLAGS_KEY: &str = "target.x86_64-pc-windows-msvc.rustflags";
/// The linker option that keeps only the PDB's file name in the image's debug directory.
pub const PDBALTPATH: &str = "link-arg=/PDBALTPATH:%_PDB%";

/// A root the build reads sources from, and what its prefix becomes in the binaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub from: String,
    pub to: &'static str,
}

/// The roots to remap, in this order: the user profile, `CARGO_HOME` and `RUSTUP_HOME` when set, and the
/// repository; only an empty one is left out. rustc applies the last remap that matches, so a root inside an
/// earlier one (`CARGO_HOME` inside the profile) gets its own name. None is dropped as covered by another:
/// rustc compares the prefixes case-sensitively (the drive letter aside), so a `CARGO_HOME` written in another case
/// than the profile is matched by no other root (N3-SG6R-05).
pub fn roots(profile: &str, cargo_home: &str, rustup_home: &str, repo: &str) -> Vec<Root> {
    [
        (profile, "%USERPROFILE%"),
        (cargo_home, "%CARGO_HOME%"),
        (rustup_home, "%RUSTUP_HOME%"),
        (repo, "%PERFY%"),
    ]
    .into_iter()
    .map(|(from, to)| (from.trim_end_matches(['\\', '/']), to))
    .filter(|(from, _)| !from.is_empty())
    .map(|(from, to)| Root {
        from: from.to_owned(),
        to,
    })
    .collect()
}

/// A TOML basic string (quotes and backslashes escaped; control characters refused).
fn toml_string(s: &str) -> Result<String, String> {
    if s.chars().any(char::is_control) {
        return Err("a remapped path holds a control character".to_owned());
    }
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// The `--config` arguments of a release build for these roots.
pub fn config_args(roots: &[Root]) -> Result<Vec<String>, String> {
    let mut flags = Vec::new();
    for r in roots {
        if r.from.contains('=') {
            return Err(
                "a remapped path holds '=', which --remap-path-prefix cannot express".to_owned(),
            );
        }
        flags.push(toml_string(&format!(
            "--remap-path-prefix={}={}",
            r.from, r.to
        ))?);
    }
    flags.push(toml_string("-C")?);
    flags.push(toml_string(PDBALTPATH)?);
    Ok(vec![
        "--config".to_owned(),
        format!("{RUSTFLAGS_KEY}=[{}]", flags.join(", ")),
    ])
}

/// [`config_args`] for this process's environment and the repository `repo`; the profile must be known.
pub fn release_config(repo: &Path) -> Result<Vec<String>, String> {
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    let profile = var("USERPROFILE");
    if profile.is_empty() {
        return Err("USERPROFILE is not set, so the release build cannot remap it".to_owned());
    }
    config_args(&roots(
        &profile,
        &var("CARGO_HOME"),
        &var("RUSTUP_HOME"),
        &repo.to_string_lossy(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(from: &str, to: &'static str) -> Root {
        Root {
            from: from.to_owned(),
            to,
        }
    }

    /// Every non-empty root is kept, trailing separators trimmed, in the order profile, `CARGO_HOME`,
    /// `RUSTUP_HOME`, repository (rustc applies the last match, so the more specific roots come last).
    #[test]
    fn every_root_is_kept_in_order_and_empty_ones_are_left_out() {
        let r = roots(
            r"C:\Users\Alice Perfy\",
            r"C:\Users\Alice Perfy\.cargo",
            "",
            r"C:\Users\Alice Perfy\git\Perfy",
        );
        assert_eq!(
            r,
            [
                root(r"C:\Users\Alice Perfy", "%USERPROFILE%"),
                root(r"C:\Users\Alice Perfy\.cargo", "%CARGO_HOME%"),
                root(r"C:\Users\Alice Perfy\git\Perfy", "%PERFY%"),
            ]
        );
    }

    /// N3-SG6R-05: a `CARGO_HOME` or `RUSTUP_HOME` inside the profile but written in another case is kept; it was
    /// dropped by a case-insensitive comparison, while rustc's case-sensitive match left its paths unmapped.
    #[test]
    fn a_root_in_another_case_than_the_profile_is_kept() {
        let r = roots(
            r"C:\Users\Alice",
            r"c:\users\alice\.cargo",
            r"C:\USERS\ALICE\.rustup",
            r"D:\src\Perfy",
        );
        assert_eq!(
            r,
            [
                root(r"C:\Users\Alice", "%USERPROFILE%"),
                root(r"c:\users\alice\.cargo", "%CARGO_HOME%"),
                root(r"C:\USERS\ALICE\.rustup", "%RUSTUP_HOME%"),
                root(r"D:\src\Perfy", "%PERFY%"),
            ]
        );
    }

    #[test]
    fn the_config_value_is_a_toml_array_of_escaped_strings() {
        let args = config_args(&roots(r#"C:\Users\O"Brien"#, "", "", "")).unwrap();
        assert_eq!(args[0], "--config");
        assert_eq!(
            args[1],
            r#"target.x86_64-pc-windows-msvc.rustflags=["--remap-path-prefix=C:\\Users\\O\"Brien=%USERPROFILE%", "-C", "link-arg=/PDBALTPATH:%_PDB%"]"#
        );
        assert!(config_args(&roots(r"C:\Users\a=b", "", "", "")).is_err());
        assert!(config_args(&roots("C:\\Users\\a\nb", "", "", "")).is_err());
    }
}
