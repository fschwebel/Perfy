//! Build-environment pin check: variables, configuration files and toolchain overrides that could silently
//! change how C code or Rust code is compiled or linked (and drop the hardening flags) must not exist
//! outside `.cargo/config.toml` and `rust-toolchain.toml`.
//!
//! One exception, which this check does not see (decision D1, SG6D-F11): the release builds of `cargo xtask msi`
//! and `cargo xtask hardening` append the computed `--remap-path-prefix` flags and `-C link-arg=/PDBALTPATH:%_PDB%`
//! to the target's rustflags through `--config` (`remap.rs`). Cargo joins them after the rustflags of
//! `.cargo/config.toml`, so the hardening flags stay; they rewrite path strings only. No other flag is passed
//! that way.
//!
//! The check runs at the start of `cargo xtask check`, `bench-format`, `hardening`, `manifests`, `msi`,
//! `screenshots` and `stage`. Values are never printed, because they can contain paths with the user name.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Variables pinned in `.cargo/config.toml` `[env]` (with `force = true`), with the only accepted value.
pub const PINNED: &[(&str, &str)] = &[
    ("CFLAGS_X86_64_PC_WINDOWS_MSVC", "/guard:cf"),
    ("CXXFLAGS_X86_64_PC_WINDOWS_MSVC", "/guard:cf"),
    ("LIBSQLITE3_SYS_USE_PKG_CONFIG", "0"),
    (
        "LIBSQLITE3_FLAGS",
        "-DSQLITE_OMIT_LOAD_EXTENSION -USQLITE_ENABLE_LOAD_EXTENSION -USQLITE_USE_URI -DSQLITE_DQS=0 -DSQLITE_TRUSTED_SCHEMA=0 -USQLITE_ENABLE_FTS3 -USQLITE_ENABLE_FTS3_PARENTHESIS -USQLITE_ENABLE_FTS5 -USQLITE_ENABLE_RTREE -USQLITE_ENABLE_DBSTAT_VTAB -USQLITE_SOUNDEX -USQLITE_ENABLE_COLUMN_METADATA -DSQLITE_OMIT_SHARED_CACHE",
    ),
];

/// Exact variable names that must not be set.
pub const FORBIDDEN: &[&str] = &[
    // C and C++ toolchain selection and flags read by the cc crate (VAR, HOST_VAR, TARGET_VAR forms).
    "CC",
    "CXX",
    "AR",
    "ARFLAGS",
    "HOST_CC",
    "HOST_CXX",
    "HOST_AR",
    "HOST_CFLAGS",
    "HOST_CXXFLAGS",
    "HOST_ARFLAGS",
    "TARGET_CC",
    "TARGET_CXX",
    "TARGET_AR",
    "TARGET_CFLAGS",
    "TARGET_CXXFLAGS",
    "TARGET_ARFLAGS",
    "CRATE_CC_NO_DEFAULTS",
    "CC_FORCE_DISABLE",
    // cc 1.8 and later: picks clang-cl instead of cl.exe when it is installed.
    "CC_PREFER_CLANG_CL_OVER_MSVC",
    // Options that cl.exe and link.exe read from the environment (prepended and appended).
    "CL",
    "_CL_",
    "LINK",
    "_LINK_",
    // Rust compiler, wrappers, flags and toolchain selection.
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC_BOOTSTRAP",
    "RUSTDOC",
    "RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_ENCODED_RUSTDOCFLAGS",
    "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTDOC",
    "CARGO_BUILD_RUSTFLAGS",
    "CARGO_BUILD_RUSTDOCFLAGS",
    "CARGO_BUILD_TARGET",
];

/// Variable-name prefixes that must not be set (unless pinned above).
pub const FORBIDDEN_PREFIXES: &[&str] = &[
    "LIBSQLITE3_",
    "SQLITE_MAX_",
    "CFLAGS",
    "CXXFLAGS",
    "CC_",
    "CXX_",
    // cc: the C++ standard library to link (CXXSTDLIB, its _STATIC switch and target forms), which adds a
    // library to a C++ build's link (the broker shim, feature rmsdk).
    "CXXSTDLIB",
    "HOST_CXXSTDLIB",
    "TARGET_CXXSTDLIB",
    "AR_",
    "ARFLAGS_",
    "CARGO_PROFILE_",
    "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_",
    "CARGO_UNSTABLE_",
];

/// Returns the names of offending variables (values are never printed).
pub fn problems<'a>(vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    let mut out = Vec::new();
    for (name, value) in vars {
        let upper = name.to_ascii_uppercase();
        if let Some((_, pinned)) = PINNED.iter().find(|(n, _)| *n == upper) {
            if value != *pinned {
                out.push(format!(
                    "{name} differs from the value pinned in .cargo/config.toml"
                ));
            }
            continue;
        }
        if FORBIDDEN.contains(&upper.as_str())
            || FORBIDDEN_PREFIXES.iter().any(|p| upper.starts_with(p))
        {
            out.push(format!("{name} is set"));
        }
    }
    out
}

/// Like [`problems`], for raw environment entries (names or values that are not valid Unicode are
/// compared lossily instead of making the check panic).
pub fn problems_os(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<String> {
    let vars: Vec<(String, String)> = vars
        .into_iter()
        .map(|(n, v)| {
            (
                n.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    problems(vars.iter().map(|(n, v)| (n.as_str(), v.as_str())))
}

/// The `PERFY_` variables a gate accepts (R477-F7): build inputs and settings that no test of the gate reads
/// (`PERFY_RMSDK_DIR` builds the `rmsdk` feature, which the gate does not build; `PERFY_MACHINE_PROFILE` is read by
/// the `hw` tier only).
pub const GATE_PERFY_ALLOWED: &[&str] = &["PERFY_RMSDK_DIR", "PERFY_MACHINE_PROFILE"];

/// R477-F7: the test-control and child-role variables set in a gate's environment. With `PERFY_BLESS=1` every golden
/// test rewrites its golden and passes, `PERFY_TEST_CASE` runs one case of every property and `PERFY_TEST_SEED`
/// changes their seeds, and a child-role variable (`PERFY_STORE_MIGRATE_DB`, `PERFY_T_HELPER`, ...) makes a test
/// process act as another test's helper: every `PERFY_` variable but [`GATE_PERFY_ALLOWED`] is refused. Names only,
/// never values.
pub fn test_control_problems<'a>(
    vars: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<String> {
    vars.into_iter()
        .map(|(name, _)| name)
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with("PERFY_") && !GATE_PERFY_ALLOWED.contains(&upper.as_str())
        })
        .map(|name| {
            format!(
                "{name} is set: a test-control or child-role variable changes what the tests check (unset it for the \
                 gate)"
            )
        })
        .collect()
}

/// The gate's environment check (step "env pins"): [`current_problems`] and [`test_control_problems`].
pub fn gate_problems() -> Vec<String> {
    let vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(n, v)| {
            (
                n.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let mut out = current_problems();
    out.extend(test_control_problems(
        vars.iter().map(|(n, v)| (n.as_str(), v.as_str())),
    ));
    out
}

/// Cargo configuration files that apply to this repository but live outside it: in one of `parents` (the
/// parent folders of the repository), or in Cargo's home folder.
pub fn config_file_problems<'a>(
    parents: impl IntoIterator<Item = &'a Path>,
    cargo_home: Option<&Path>,
) -> Vec<String> {
    let mut out = Vec::new();
    for dir in parents {
        for name in ["config", "config.toml"] {
            if dir.join(".cargo").join(name).exists() {
                out.push(format!(
                    "a parent folder of the repository has .cargo\\{name}, which Cargo applies to this build"
                ));
            }
        }
    }
    if let Some(home) = cargo_home {
        for name in ["config", "config.toml"] {
            if home.join(name).exists() {
                out.push(format!(
                    "Cargo's home folder has {name}, which Cargo applies to this build"
                ));
            }
        }
    }
    out
}

/// The toolchain channel pinned in `rust-toolchain.toml`.
pub fn pinned_channel(toolchain_file: &str) -> Option<&str> {
    toolchain_file.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "channel").then(|| value.trim().trim_matches('"'))
    })
}

/// A problem if `rustc --version` output does not report the pinned channel.
pub fn toolchain_problem(rustc_version: &str, channel: &str) -> Option<String> {
    let reported = rustc_version.split_whitespace().nth(1).unwrap_or("");
    (reported != channel).then(|| {
        format!(
            "rustc reports version {reported:?}, but rust-toolchain.toml pins {channel} (rustup override or RUSTUP_TOOLCHAIN?)"
        )
    })
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".cargo")))
}

/// Every problem of the current process environment, configuration files and toolchain.
pub fn current_problems() -> Vec<String> {
    let repo = crate::repo_root();
    let mut out = problems_os(std::env::vars_os());
    out.extend(config_file_problems(
        repo.ancestors().skip(1),
        cargo_home().as_deref(),
    ));
    let toolchain = std::fs::read_to_string(repo.join("rust-toolchain.toml")).unwrap_or_default();
    match pinned_channel(&toolchain) {
        None => out.push("rust-toolchain.toml has no channel".to_owned()),
        Some(channel) => match crate::gaterun::output_within(
            crate::progpath::command("rustc.exe")
                .arg("--version")
                .current_dir(&repo),
            crate::gaterun::SHORT_LIMIT,
        ) {
            Ok(o) if o.status.success() => {
                out.extend(toolchain_problem(
                    &String::from_utf8_lossy(&o.stdout),
                    channel,
                ));
            }
            _ => out.push("cannot run rustc --version".to_owned()),
        },
    }
    out
}

/// Prints the problems of the current environment and returns whether there were none.
pub fn require_clean(command: &str) -> bool {
    let found = current_problems();
    for p in &found {
        eprintln!("{command}: build environment: {p}");
    }
    found.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStringExt;

    #[test]
    fn pinned_values_are_accepted_and_other_values_rejected() {
        assert!(
            problems([
                ("CFLAGS_x86_64_pc_windows_msvc", "/guard:cf"),
                ("CXXFLAGS_x86_64_pc_windows_msvc", "/guard:cf"),
            ])
            .is_empty()
        );
        assert_eq!(
            problems([("CFLAGS_x86_64_pc_windows_msvc", "/O2")]).len(),
            1
        );
        assert_eq!(problems([("CXXFLAGS_x86_64_pc_windows_msvc", "")]).len(), 1);
    }

    #[test]
    fn hardening_overrides_are_rejected_case_insensitively() {
        let found = problems([
            ("RustFlags", "-C opt-level=0"),
            ("LIBSQLITE3_FLAGS", "-DX"),
            ("CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS", "false"),
            ("PATH", r"C:\Windows"),
        ]);
        assert_eq!(found.len(), 3, "{found:?}");
    }

    /// R477-F7: a gate refuses the test-control and child-role variables (by name, in any case, never showing the
    /// value) and accepts the listed build inputs; the build pins alone did not see them.
    #[test]
    fn test_control_and_child_role_variables_are_refused_in_a_gate() {
        let vars = [
            ("PERFY_BLESS", "1"),
            ("perfy_test_case", "3"),
            ("PERFY_TEST_SEED", "secret-seed"),
            ("PERFY_STORE_MIGRATE_DB", r"C:\x\perfy.db"),
            ("PERFY_RMSDK_DIR", r"C:\sdk"),
            ("PERFY_MACHINE_PROFILE", r"C:\m.toml"),
            ("PATH", r"C:\Windows"),
        ];
        assert!(problems(vars).is_empty());
        let found = test_control_problems(vars);
        let names: Vec<&str> = found
            .iter()
            .map(|p| p.split(' ').next().unwrap_or_default())
            .collect();
        assert_eq!(
            names,
            [
                "PERFY_BLESS",
                "perfy_test_case",
                "PERFY_TEST_SEED",
                "PERFY_STORE_MIGRATE_DB"
            ]
        );
        assert!(
            found
                .iter()
                .all(|p| !p.contains("secret-seed") && !p.contains(r"C:\x")),
            "{found:?}"
        );
    }

    #[test]
    fn wrapper_aliases_compiler_selectors_and_msvc_option_variables_are_rejected() {
        let names = [
            "CARGO_BUILD_RUSTC_WRAPPER",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
            "RUSTC",
            "CARGO_BUILD_RUSTC",
            "CARGO_BUILD_RUSTDOCFLAGS",
            "HOST_CC",
            "TARGET_CXX",
            "TARGET_CXXFLAGS",
            "AR_x86_64_pc_windows_msvc",
            "CL",
            "_CL_",
            "CC_PREFER_CLANG_CL_OVER_MSVC",
            "link",
            "_LINK_",
            "CARGO_UNSTABLE_BUILD_STD",
        ];
        let found = problems(names.iter().map(|n| (*n, "x")));
        assert_eq!(found.len(), names.len(), "{found:?}");
        assert!(problems([("CARGO_TARGET_DIR", "x"), ("CARGO_BUILD_JOBS", "8")]).is_empty());
    }

    /// Security review of item 350, F01: cc adds the library named by CXXSTDLIB to a C++ build's link, and
    /// CXXSTDLIB_STATIC (cc 1.6 and later) links it statically.
    #[test]
    fn the_cxx_standard_library_switches_are_rejected() {
        let names = [
            "CXXSTDLIB",
            "cxxstdlib",
            "CXXSTDLIB_STATIC",
            "CXXSTDLIB_x86_64_pc_windows_msvc",
            "CXXSTDLIB_STATIC_x86_64-pc-windows-msvc",
            "HOST_CXXSTDLIB",
            "TARGET_CXXSTDLIB_STATIC",
        ];
        let found = problems(names.iter().map(|n| (*n, "x")));
        assert_eq!(found.len(), names.len(), "{found:?}");
    }

    #[test]
    fn non_unicode_entries_do_not_panic() {
        let bad = OsString::from_wide(&[0xD800]);
        assert!(problems_os([(OsString::from("FOO"), bad.clone())]).is_empty());
        assert_eq!(problems_os([(OsString::from("RUSTFLAGS"), bad)]).len(), 1);
    }

    #[test]
    fn configuration_files_outside_the_repository_are_reported() {
        let root = std::env::temp_dir().join(format!("perfy-envpins-{}", std::process::id()));
        let repo = root.join("parent").join("repo");
        let home = root.join("home");
        std::fs::create_dir_all(repo.join(".cargo")).expect("repo");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::write(repo.join(".cargo").join("config.toml"), "").expect("own config");
        // Only the folders inside the test root count, whatever exists above it on this machine.
        let parents = || {
            repo.ancestors()
                .skip(1)
                .take_while(|d| d.starts_with(&root))
        };
        assert!(config_file_problems(parents(), Some(&home)).is_empty());

        std::fs::create_dir_all(root.join("parent").join(".cargo")).expect("parent");
        std::fs::write(root.join("parent").join(".cargo").join("config"), "")
            .expect("parent config");
        std::fs::write(home.join("config.toml"), "").expect("home config");
        assert_eq!(config_file_problems(parents(), Some(&home)).len(), 2);
        std::fs::remove_dir_all(&root).expect("clean up");
    }

    /// 215 (DEC-195, BC-1300): the shipped executables run on every CPU that runs a supported Windows 11, which
    /// includes CPUs without AVX2 (Gemini Lake Celeron, Pentium Gold G5400): the build's CPU level is x86-64-v2.
    #[test]
    fn the_cpu_level_runs_on_every_windows_11_cpu() {
        let config = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(".cargo")
                .join("config.toml"),
        )
        .expect("read .cargo/config.toml");
        let levels: Vec<&str> = config
            .split('"')
            .filter(|s| s.starts_with("target-cpu=") || s.contains("target-feature=+avx"))
            .collect();
        assert_eq!(levels, ["target-cpu=x86-64-v2"]);
    }

    /// DEC-61, DEC-244: Cargo's resolver itself keeps crate versions younger than 14 days out of Cargo.lock.
    #[test]
    fn resolution_keeps_the_14_day_cooldown() {
        let config = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(".cargo")
                .join("config.toml"),
        )
        .expect("read .cargo/config.toml");
        let registry = config
            .split("\n[")
            .find(|table| table.starts_with("registry]"))
            .expect("a [registry] table");
        let ages: Vec<&str> = registry
            .lines()
            .filter(|l| l.starts_with("global-min-publish-age"))
            .collect();
        assert_eq!(ages, ["global-min-publish-age = \"14 days\""]);
    }

    #[test]
    fn the_toolchain_must_report_the_pinned_channel() {
        let file = "[toolchain]\nchannel = \"1.99.0\"\ncomponents = [\"rustfmt\"]\n";
        assert_eq!(pinned_channel(file), Some("1.99.0"));
        assert!(toolchain_problem("rustc 1.99.0 (b940084d7 2026-09-28)\n", "1.99.0").is_none());
        assert!(toolchain_problem("rustc 1.100.0-nightly (abc 2026-10-01)\n", "1.99.0").is_some());
    }
}
