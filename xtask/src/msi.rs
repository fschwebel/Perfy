//! `cargo xtask msi`: builds, validates, lints and audits the per-machine package (architecture.md §7.1, §7.8,
//! DD3 / DEC-83). Nothing is installed: Windows Installer is used only to validate (ICE, through WiX) and the
//! package is read only through `msi.dll` opened read-only.
//!
//! Steps:
//! 1. build-environment pins, then the WiX tool's per-use check (`tools::verified_wix`), the VC runtime
//!    pin against the build toolset's redistributable (`vcredist`) and the bundled PresentMon executable
//!    (`presentmon::verified_presentmon`: size, SHA-256, Authenticode signer and thumbprint, M8);
//! 2. a `--locked --offline` release build of the shipped binaries and of `perfy_setup.dll` in a fresh target
//!    folder (`target\msi\cargo`, emptied first); `perfy-broker.exe` is built with feature `rmsdk` (the Ryzen
//!    Master shim compiled against the SDK headers under `PERFY_RMSDK_DIR`, which must be set) in a target
//!    folder of its own (`target\msi\cargo-rmsdk`), so the custom-action DLL keeps the default features, and
//!    copied into the release folder the package binds;
//! 3. the hardening check of every payload executable (as `cargo xtask hardening`: image flags, imports
//!    within the allow-list of that binary, manifest, no test-double code) applied to the exact files the
//!    package carries, the rmsdk broker included (M0b5B-F03), plus the check that the broker carries the
//!    shim; and of the custom-action DLL: image flags, imports within its own allow-list and no C runtime
//!    DLL, exports exactly the entry points; the PresentMon executable (third-party, not hardened by Perfy's
//!    flags) and its licence text are copied into the release folder and must keep their pinned SHA-256; so are
//!    the three pinned PawnIO modules and their licence text (`pawnio::verified_modules`, M9.12);
//! 4. `wix build` of `installer\perfy.wxs` (core schema, no `-ext`) with a monotonic development version;
//! 5. `wix msi validate` (ICE): zero errors, warnings only from [`ALLOWED_ICE_WARNINGS`], suppressed ICEs only
//!    from [`SUPPRESSED_ICES`], each with its reason;
//! 6. the table lint and golden diff (`perfy-msi-lint`, which also expands the embedded cabinet with System32
//!    `expand.exe` and compares every payload file with the build, and compares the Icon stream with the
//!    committed `assets\icon\perfy.ico`, M5.9);
//! 7. the SHA-256 of the package (read before and after the lint, and equal) and of every payload file, the
//!    artefact leak check of the package (its streams, the custom-action DLL among them, and the files of its
//!    expanded cabinet) and of the files it binds from the release folder, never the folder's build-only files
//!    ([`leakcheck_inputs`]; SG6D-F11: no identifier of this machine or user; the release builds remap the profile
//!    and repository paths, `remap.rs`), and the lint record `target\msi\<package>.lint.json` that
//!    `cargo xtask stage` requires for an `.msi` payload (`msirecord`, D-F01).
//!
//! `cargo xtask msi --version <x.y.z>` sets the version and builds a release: before anything else the build
//! refuses a version that has no entry in `CHANGELOG.md` (`changelog::require`; an `Unreleased` entry does not
//! count). A build without `--version` gets a time-derived development version and no entry is needed; its lint
//! record says `changelog: none (development version)`. `--bless` rewrites `installer/expected/tables.txt`
//! after a reviewed change. `--test-variant` builds the test-only injected-failure package of MSI-T3
//! (`target\msi\test\perfy-<version>-x64-test-injected-failure.msi`, SG2-42): steps 1 to 5 as above, then
//! step 6 must see the lint refuse it for its marker, and no lint record is written, so `cargo xtask stage`
//! refuses it as an ordinary package.

use crate::hardening;
use crate::pe::Pe;
use crate::sha256::{hex, sha256};
use crate::tools;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// The payload executables (file name stems) and the custom-action DLL.
pub const PAYLOAD: [&str; 4] = ["perfy-collector", "perfy-agent", "perfy", "perfy-broker"];
pub const SETUP_DLL: &str = "perfy_setup.dll";

/// The build input of the broker's Ryzen Master shim (security-architecture.md §4): the folder of the
/// public Monitoring SDK that holds `include\IPlatform.h`. Read by `perfy-broker`'s build script only, never at
/// run time; `AMDRMSDKPATH` (another SDK flavour) is never read.
pub const RMSDK_ENV: &str = "PERFY_RMSDK_DIR";
/// The import that only the shim's C++ exception handling brings into `perfy-broker.exe` (`/EHsc`): its
/// presence shows the package's broker was built with feature `rmsdk`.
pub const RMSDK_MARKER_IMPORT: (&str, &str) = ("vcruntime140_1.dll", "__CxxFrameHandler4");

/// The SDK folder for the rmsdk build, from the value of [`RMSDK_ENV`]: an absolute folder that holds
/// `include\IPlatform.h`. A missing or other value stops `cargo xtask msi` before anything is built.
pub fn rmsdk_input(value: Option<std::ffi::OsString>) -> Result<PathBuf, String> {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return Err(format!(
            "{RMSDK_ENV} is not set: the package's perfy-broker.exe is built with feature `rmsdk`, which \
             compiles the Ryzen Master shim against the public Monitoring SDK headers; set it to the SDK folder \
             that holds include\\IPlatform.h (a build input only, never read at run time; never AMDRMSDKPATH)"
        ));
    };
    let dir = PathBuf::from(value);
    if !dir.is_absolute() || !dir.join("include").join("IPlatform.h").is_file() {
        return Err(format!(
            "{RMSDK_ENV}={} is not an absolute folder holding include\\IPlatform.h",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Problems when `perfy-broker.exe` does not carry the rmsdk shim (built without the feature).
pub fn rmsdk_build_problems(functions: &[(String, String)]) -> Vec<String> {
    let (dll, function) = RMSDK_MARKER_IMPORT;
    if functions
        .iter()
        .any(|(d, f)| d.eq_ignore_ascii_case(dll) && f == function)
    {
        Vec::new()
    } else {
        vec![format!(
            "does not import {dll}!{function}: built without feature rmsdk (the Ryzen Master shim is missing)"
        )]
    }
}

/// The custom-action DLL's exports (`perfy-broker/src/setup/lib.rs`), sorted as in the export table.
pub const SETUP_EXPORTS: [&str; 14] = [
    "PerfyBrokerOff",
    "PerfyBrokerOffRollback",
    "PerfyBrokerOn",
    "PerfyBrokerOnRollback",
    "PerfyCommit",
    "PerfyConfigure",
    "PerfyConfigureRollback",
    "PerfyFrameTimingOff",
    "PerfyFrameTimingOffRollback",
    "PerfyFrameTimingOn",
    "PerfyFrameTimingOnRollback",
    "PerfyPurge",
    "PerfyUnconfigure",
    "PerfyUnconfigureRollback",
];

/// System DLLs the custom-action DLL may import beyond kernel32, ntdll, bcryptprimitives and the API sets
/// (architecture.md §7.4 "Binary rules"). No COM (C2-F02: ole32 and oleaut32 were allowed and never used).
pub const SETUP_DLL_IMPORTS: [&str; 3] = ["advapi32.dll", "msi.dll", "netapi32.dll"];

/// Functions the custom-action DLL must never import (prefixes): process, shell, window, COM, library-search
/// and environment changes, temporary folders, other processes (SG2-34).
pub const SETUP_DENIED_FUNCTIONS: [&str; 19] = [
    "CreateProcess",
    "ShellExecute",
    "WinExec",
    "MessageBox",
    "LoadLibraryW",
    "LoadLibraryExA",
    "LoadPackagedLibrary",
    "SetDllDirectory",
    "AddDllDirectory",
    "SetCurrentDirectory",
    "SetEnvironmentVariable",
    "ExpandEnvironmentStrings",
    "SearchPath",
    "GetTempPath",
    "GetTempFileName",
    "CoCreateInstance",
    "CoInitialize",
    "CreateRemoteThread",
    "OpenProcess",
];

/// Prefixes of functions that read the environment, the current directory or the command line, or load
/// code: each import that matches one must be listed in [`SETUP_REASONED_IMPORTS`] (C2-F02, BC-21).
pub const SETUP_GUARDED_PREFIXES: [&str; 9] = [
    "LoadLibrary",
    "GetProcAddress",
    "GetModuleHandle",
    "GetModuleFileName",
    "GetEnvironment",
    "FreeEnvironment",
    "GetCurrentDirectory",
    "GetFullPathName",
    "GetCommandLine",
];

/// The guarded imports the linked std and static C runtime bring, each with the code that uses it. None is
/// named by the setup sources (`sources_use_no_forbidden_api`). "kernel32.dll" in lower case is std's own
/// link name; "KERNEL32.dll" comes from the C runtime and std's import libraries.
pub const SETUP_REASONED_IMPORTS: [(&str, &str); 13] = [
    (
        "LoadLibraryA",
        "std's backtrace capture loads dbghelp.dll; it runs only from std's default panic hook, which every \
         export replaces before any job code (perfy_setup lib.rs install_panic_hook; test \
         the_guard_runs_no_default_hook_even_with_rust_backtrace_set)",
    ),
    (
        "GetEnvironmentVariableW",
        "std::env::var_os, called only by std's default panic hook (RUST_BACKTRACE), which is replaced",
    ),
    (
        "GetCurrentDirectoryW",
        "std's backtrace printer shortens paths against the current directory; default panic hook only",
    ),
    (
        "GetEnvironmentStringsW",
        "static C runtime start-up copies the environment block; no Perfy code reads it",
    ),
    (
        "FreeEnvironmentStringsW",
        "static C runtime start-up, with GetEnvironmentStringsW",
    ),
    (
        "GetCommandLineA",
        "static C runtime start-up copies the host's command line; no Perfy code reads it",
    ),
    (
        "GetCommandLineW",
        "static C runtime start-up, with GetCommandLineA",
    ),
    (
        "GetFullPathNameW",
        "std::fs turns paths into the verbatim form; the setup passes only the fixed absolute layout",
    ),
    (
        "LoadLibraryExW",
        "std's and the C runtime's on-demand loads of system DLLs by full name or with a System32 search flag \
         (origin inferred from the link name, not traced)",
    ),
    (
        "GetProcAddress",
        "std's and the C runtime's optional-function lookups in already loaded system DLLs",
    ),
    (
        "GetModuleHandleW",
        "std's and the C runtime's lookups of already loaded system DLLs",
    ),
    (
        "GetModuleHandleExW",
        "the C runtime's lookup of its own module",
    ),
    (
        "GetModuleFileNameW",
        "the C runtime and std read the path of a loaded module; nothing is loaded from it",
    ),
];

/// Problems of the custom-action DLL's imported functions: a denied function, or a guarded one without a
/// recorded reason.
pub fn setup_function_problems(functions: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (dll, name) in functions {
        if SETUP_DENIED_FUNCTIONS.iter().any(|p| name.starts_with(p)) {
            out.push(format!("imports the denied function {dll}!{name}"));
        } else if SETUP_GUARDED_PREFIXES.iter().any(|p| name.starts_with(p))
            && !SETUP_REASONED_IMPORTS.iter().any(|(n, _)| n == name)
        {
            out.push(format!(
                "imports {dll}!{name}, which reads the environment or loads code and has no recorded reason"
            ));
        }
        if dll.to_ascii_lowercase().starts_with("dbghelp") {
            out.push(format!("imports {dll}"));
        }
    }
    out
}

/// ICE warnings accepted, with the reason (SG2-38).
pub const ALLOWED_ICE_WARNINGS: [(&str, &str); 2] = [
    (
        "ICE61",
        "AllowSameVersionUpgrades: development builds of the same hour share a version and must still upgrade",
    ),
    (
        "ICE69",
        "the Start-menu shortcut's component references perfy.exe of another component of the same feature (Core)",
    ),
];

/// ICEs suppressed, with the reason (SG2-38; listed for review at SG2).
pub const SUPPRESSED_ICES: [(&str, &str); 1] = [(
    "ICE57",
    "the shortcut component's KeyPath is HKMU, which is HKLM in this per-machine package (ALLUSERS=1); ICE57 \
     cannot tell and reports it as possibly per-user, while an HKLM KeyPath fails ICE38 and ICE43 and an \
     HKCU one would write per-user state (architecture.md 7.1)",
)];

/// WiX build warnings accepted, with the reason.
pub const ALLOWED_WIX_WARNINGS: [(&str, &str); 1] = [(
    "WIX1149",
    "ServiceConfig (MsiServiceConfig) is used for the SID type, required privileges, preshutdown timeout and \
     failure-actions flag, which the custom action reads back; the failure actions themselves are set by the \
     custom action (architecture.md 7.4)",
)];

/// The value of `PERFY_TEST_VARIANT` in the test-only package, and the lint's message for it.
pub const TEST_VARIANT: &str = "injected-failure";
pub const TEST_VARIANT_REFUSAL: &str = "test-only package variant";

/// 2026-10-01T00:00:00Z: the epoch of the development build number.
const BUILD_EPOCH: u64 = 1_790_812_800;

/// The development version `0.<minor>.<hours since 2026-10-01>` of the workspace version `0.<minor>.<patch>`:
/// monotonic across branches and worktrees, at most 65535 (7.4 years).
pub fn dev_version(workspace: &str, now_secs: u64) -> Result<String, String> {
    let mut parts = workspace.split('.');
    let (Some("0"), Some(minor), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!(
            "workspace version {workspace} is not 0.<minor>.<patch>"
        ));
    };
    let minor: u32 = minor
        .parse()
        .map_err(|_| format!("workspace version {workspace}"))?;
    let hours = now_secs.saturating_sub(BUILD_EPOCH) / 3600;
    if minor > 255 || hours > 65_535 {
        return Err("the development version is out of the Windows Installer range".into());
    }
    Ok(format!("0.{minor}.{hours}"))
}

/// `major.minor.build` within Windows Installer's ranges (255.255.65535).
pub fn valid_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3
        && parts.iter().zip([255u32, 255, 65_535]).all(|(p, max)| {
            !p.is_empty()
                && p.len() <= 5
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u32>().is_ok_and(|n| n <= max)
        })
}

/// Hardening problems of the custom-action DLL.
pub fn dll_problems(bytes: &[u8]) -> Vec<String> {
    let mut out = hardening::image_problems(bytes, &SETUP_DLL_IMPORTS);
    out.extend(hardening::test_double_problems(bytes));
    match Pe::parse(bytes) {
        Ok(pe) => {
            if !pe.is_dll().unwrap_or(false) {
                out.push("not a DLL".into());
            }
            match pe.imported_functions() {
                Ok(functions) => out.extend(setup_function_problems(&functions)),
                Err(e) => out.push(format!("unreadable imported functions: {e}")),
            }
            match pe.imported_dlls() {
                Ok(dlls) => {
                    for dll in dlls {
                        let lower = dll.to_ascii_lowercase();
                        if lower.starts_with("vcruntime")
                            || lower.starts_with("msvcp")
                            || lower.starts_with("api-ms-win-crt-")
                            || lower.starts_with("ucrtbase")
                        {
                            out.push(format!("imports the C runtime ({dll}); it must be static"));
                        }
                    }
                }
                Err(e) => out.push(format!("unreadable imports: {e}")),
            }
            match pe.exported_names() {
                Ok(mut names) => {
                    names.sort();
                    if names != SETUP_EXPORTS {
                        out.push(format!("exports {names:?}, not exactly {SETUP_EXPORTS:?}"));
                    }
                }
                Err(e) => out.push(format!("unreadable exports: {e}")),
            }
        }
        Err(e) => out.push(format!("unreadable image: {e}")),
    }
    out
}

/// The ICE codes of `wix msi validate` output lines of one severity (`error` or `warning`).
pub fn ice_codes(output: &str, severity: &str) -> Vec<String> {
    output
        .lines()
        .filter(|l| l.contains(&format!(": {severity} WIX")))
        .map(|l| {
            l.split(": ")
                .find(|part| part.starts_with("ICE"))
                .unwrap_or(l.trim())
                .to_owned()
        })
        .collect()
}

/// The WiX warning codes (`WIXnnnn`) of a `wix build` output.
pub fn wix_warnings(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| l.split(": warning ").nth(1))
        .filter_map(|rest| rest.split(':').next())
        .map(|code| code.trim().to_owned())
        .collect()
}

fn step(name: &str) {
    println!("msi: {name}");
}

fn run_logged(mut cmd: Command, what: &str) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {what}: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{what} failed:\n{text}"))
    }
}

struct Options {
    version: Option<String>,
    bless: bool,
    test_variant: bool,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        version: None,
        bless: false,
        test_variant: false,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--version" => {
                let v = it.next().ok_or("--version needs x.y.z")?;
                if !valid_version(v) {
                    return Err(format!("--version {v} is not x.y.z within 255.255.65535"));
                }
                o.version = Some(v.clone());
            }
            "--bless" => o.bless = true,
            "--test-variant" => o.test_variant = true,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if o.bless && o.test_variant {
        return Err("--bless and --test-variant exclude each other".into());
    }
    Ok(o)
}

fn fresh(folder: &Path) -> Result<(), String> {
    if folder.exists() {
        std::fs::remove_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    Ok(())
}

/// The variables that carry the package's product version and short commit into the release build, which
/// `perfy_model::build` reads with `option_env!` (BC-285). They are set on the release build's command only.
pub const PRODUCT_VERSION_ENV: &str = "PERFY_PRODUCT_VERSION";
pub const BUILD_COMMIT_ENV: &str = "PERFY_BUILD_COMMIT";

/// What the release build stamps into every binary: the product version and the short commit.
pub struct Stamp {
    pub version: String,
    pub commit: String,
}

impl Stamp {
    /// The stamp for `version` and the full commit hash `head` (shortened to 7 hexadecimal digits).
    pub fn new(version: &str, head: &str) -> Result<Stamp, String> {
        let commit = head.get(..7).unwrap_or_default();
        if !valid_version(version)
            || !commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || commit.len() != 7
        {
            return Err(format!(
                "cannot stamp version {version:?} and commit {head:?}"
            ));
        }
        Ok(Stamp {
            version: version.to_owned(),
            commit: commit.to_owned(),
        })
    }
}

fn release_build(repo: &Path, target: &Path, stamp: &Stamp, remap: &[String]) -> Command {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.env(PRODUCT_VERSION_ENV, &stamp.version)
        .env(BUILD_COMMIT_ENV, &stamp.commit);
    cmd.current_dir(repo).args([
        "build",
        "--release",
        "--locked",
        "--offline",
        "--quiet",
        "--target-dir",
    ]);
    cmd.arg(target);
    // SG6D-F11: no profile path in the payload (`remap`).
    cmd.args(remap);
    cmd
}

/// Builds the payload: everything but the broker with the default features in `target`, the broker with
/// feature `rmsdk` in `rmsdk_target` (its own folder, so `perfy_setup.dll`, a target of the same package, never
/// gets the feature), then copies the rmsdk broker into the release folder of `target`, which the package
/// binds.
fn build(
    repo: &Path,
    target: &Path,
    rmsdk_target: &Path,
    sdk: &Path,
    stamp: &Stamp,
) -> Result<PathBuf, String> {
    fresh(target)?;
    fresh(rmsdk_target)?;
    let remap = crate::remap::release_config(repo)?;
    let mut cmd = release_build(repo, target, stamp, &remap);
    for p in ["perfy-collector", "perfy-agent", "perfy", "perfy-broker"] {
        cmd.args(["--package", p]);
    }
    for b in PAYLOAD.iter().filter(|b| **b != "perfy-broker") {
        cmd.args(["--bin", b]);
    }
    cmd.arg("--lib");
    let status = cmd.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("the release build failed".into());
    }
    let mut cmd = release_build(repo, rmsdk_target, stamp, &remap);
    cmd.args([
        "--package",
        "perfy-broker",
        "--features",
        "rmsdk",
        "--bin",
        "perfy-broker",
    ])
    .env(RMSDK_ENV, sdk);
    let status = cmd.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("the release build of perfy-broker with feature rmsdk failed".into());
    }
    let release = target.join(crate::inventory::TARGET).join("release");
    let broker = rmsdk_target
        .join(crate::inventory::TARGET)
        .join("release")
        .join("perfy-broker.exe");
    let into = release.join("perfy-broker.exe");
    if into.exists() {
        return Err(format!(
            "{} exists before the rmsdk broker is copied",
            into.display()
        ));
    }
    std::fs::copy(&broker, &into)
        .map_err(|e| format!("{} to {}: {e}", broker.display(), into.display()))?;
    Ok(release)
}

/// The bundled third-party files (M8): the PresentMon executable verified against its pin and its committed
/// licence text, copied into the release folder the package binds. Refuses a copy whose SHA-256 differs from
/// the pin (the copy is hashed again, so a change between the check and the copy is caught).
pub fn bundle_presentmon(
    repo: &Path,
    release: &Path,
    exe: &Path,
) -> Result<Vec<(String, String)>, String> {
    let mut hashes = Vec::new();
    let licence = repo.join(crate::presentmon::LICENCE_PATH.replace('/', "\\"));
    for (from, name, pin) in [
        (
            exe.to_path_buf(),
            crate::presentmon::FILE_NAME,
            crate::presentmon::SHA256,
        ),
        (
            licence,
            "PresentMon-LICENSE.txt",
            crate::presentmon::LICENCE_SHA256,
        ),
    ] {
        let to = release.join(name);
        if to.exists() {
            return Err(format!("{} exists before the copy", to.display()));
        }
        std::fs::copy(&from, &to)
            .map_err(|e| format!("{} to {}: {e}", from.display(), to.display()))?;
        let bytes = std::fs::read(&to).map_err(|e| format!("{}: {e}", to.display()))?;
        let got = hex(&sha256(&bytes));
        if !got.eq_ignore_ascii_case(pin) {
            return Err(format!("{name}: SHA-256 {got} differs from the pin {pin}"));
        }
        hashes.push((name.to_owned(), got));
    }
    Ok(hashes)
}

/// The pinned PawnIO modules and their licence text (M9.12, DEC-105), from the verified
/// `pawnio-modules-<release>` folder, copied into the release folder the package binds. Refuses a copy whose size
/// or SHA-256 differs from the pin (the copy is hashed again).
pub fn bundle_pawnio(release: &Path, modules: &Path) -> Result<Vec<(String, String)>, String> {
    let mut hashes = Vec::new();
    for (name, size, pin) in crate::pawnio::FILES {
        let from = modules.join(name);
        let to = release.join(name);
        if to.exists() {
            return Err(format!("{} exists before the copy", to.display()));
        }
        std::fs::copy(&from, &to)
            .map_err(|e| format!("{} to {}: {e}", from.display(), to.display()))?;
        let bytes = std::fs::read(&to).map_err(|e| format!("{}: {e}", to.display()))?;
        let problems = crate::pawnio::content_problems(name, &bytes, size, pin);
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        hashes.push((name.to_owned(), hex(&sha256(&bytes))));
    }
    Ok(hashes)
}

/// The inputs of step 7's artefact leak check (SG6D-F11, N3-SG6R-01): the package, which the check reads stream
/// by stream with its cabinet expanded (so the custom-action DLL stream and every packed file), and the files it
/// binds from the release folder, by name (`bound`: the payload files hashed in step 3). Never the release folder
/// itself: its dep-info (`.d`), PDB, `deps`, `build` and `.fingerprint` files hold the build's absolute paths,
/// which `--remap-path-prefix` does not reach, and never ship.
pub fn leakcheck_inputs(
    package: &Path,
    release: &Path,
    bound: &[(String, String)],
) -> Vec<PathBuf> {
    std::iter::once(package.to_path_buf())
        .chain(bound.iter().map(|(file, _)| release.join(file)))
        .collect()
}

fn audit_binaries(release: &Path) -> Result<Vec<(String, String)>, String> {
    let mut hashes = Vec::new();
    let mut problems = Vec::new();
    for stem in PAYLOAD {
        let file = format!("{stem}.exe");
        match std::fs::read(release.join(&file)) {
            Ok(bytes) => {
                let mut found = hardening::exe_problems(stem, &bytes, hardening::binary_dlls(stem));
                if stem == "perfy-broker" {
                    match Pe::parse(&bytes).and_then(|pe| pe.imported_functions()) {
                        Ok(functions) => found.extend(rmsdk_build_problems(&functions)),
                        Err(e) => found.push(format!("unreadable imported functions: {e}")),
                    }
                }
                if found.is_empty() {
                    hashes.push((file, hex(&sha256(&bytes))));
                } else {
                    problems.push(format!("{file}: {}", found.join("; ")));
                }
            }
            Err(e) => problems.push(format!("{file}: {e}")),
        }
    }
    match std::fs::read(release.join(SETUP_DLL)) {
        Ok(bytes) => {
            let found = dll_problems(&bytes);
            if found.is_empty() {
                hashes.push((SETUP_DLL.to_owned(), hex(&sha256(&bytes))));
            } else {
                problems.push(format!("{SETUP_DLL}: {}", found.join("; ")));
            }
        }
        Err(e) => problems.push(format!("{SETUP_DLL}: {e}")),
    }
    if problems.is_empty() {
        Ok(hashes)
    } else {
        Err(problems.join("\n  "))
    }
}

/// The changelog rule of a release build: `--version x.y.z` needs an entry for it in `CHANGELOG.md` (checked before
/// anything is built); the record text says what was checked. The injected-failure test package is no release.
fn changelog_status(repo: &Path, options: &Options) -> Result<String, String> {
    let Some(version) = options.version.as_deref().filter(|_| !options.test_variant) else {
        return Ok("none (development version)".into());
    };
    let text = std::fs::read_to_string(repo.join(crate::changelog::FILE))
        .map_err(|e| format!("{}: {e}", crate::changelog::FILE))?;
    crate::changelog::require(&text, version)?;
    Ok(format!("entry {version}"))
}

fn run_inner(args: &[String]) -> Result<(), String> {
    let options = parse(args)?;
    let repo = crate::repo_root();
    let changelog = changelog_status(&repo, &options)?;
    let msi_dir = repo.join("target").join("msi");
    std::fs::create_dir_all(&msi_dir).map_err(|e| e.to_string())?;

    step("1/7 WiX tool, the VC runtime pin and the rmsdk build input");
    let sdk = rmsdk_input(std::env::var_os(RMSDK_ENV))?;
    println!("msi: perfy-broker is built with feature rmsdk ({RMSDK_ENV} holds the SDK headers)");
    let wix = tools::verified_wix()?;
    println!("msi: WiX {} verified", wix.version()?);
    let vc_min = crate::vcredist::check_toolset()?;
    let vc_search = crate::vcredist::just_below(crate::vcredist::VCRUNTIME_MIN)
        .map(crate::vcredist::text)
        .ok_or("the VC runtime pin has no lower version")?;
    println!("msi: VC runtime prerequisite {vc_min} (search MinVersion {vc_search})");
    let presentmon = crate::presentmon::verified_presentmon()?;
    println!(
        "msi: PresentMon {} verified (SHA-256 {}, signer {})",
        crate::presentmon::RELEASE,
        crate::presentmon::SHA256,
        crate::presentmon::SIGNER
    );
    let pawnio_modules = crate::pawnio::verified_modules()?;
    println!(
        "msi: PawnIO modules {} verified ({} files against their pins)",
        crate::pawnio::RELEASE,
        crate::pawnio::FILES.len()
    );

    let version = match options.version {
        Some(v) => v,
        None => dev_version(
            env!("CARGO_PKG_VERSION"),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        )?,
    };
    let stamp = Stamp::new(&version, &crate::msirecord::head(&repo)?)?;
    step(&format!(
        "2/7 release build in a fresh target folder, stamped {} ({})",
        stamp.version, stamp.commit
    ));
    let release = build(
        &repo,
        &msi_dir.join("cargo"),
        &msi_dir.join("cargo-rmsdk"),
        &sdk,
        &stamp,
    )?;

    step("3/7 hardening of the payload and of the custom-action DLL");
    let mut hashes = audit_binaries(&release)?;
    hashes.extend(bundle_presentmon(&repo, &release, &presentmon)?);
    hashes.extend(bundle_pawnio(&release, &pawnio_modules)?);
    for (file, hash) in &hashes {
        println!("msi: {file} ok, sha256 {hash}");
    }

    step(&format!("4/7 wix build, version {version}"));
    let temp = msi_dir.join("tmp");
    let obj = msi_dir.join("obj");
    for d in [&temp, &obj] {
        let _ = std::fs::remove_dir_all(d);
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let package = if options.test_variant {
        let dir = msi_dir.join("test");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        dir.join(format!("perfy-{version}-x64-test-{TEST_VARIANT}.msi"))
    } else {
        msi_dir.join(format!("perfy-{version}-x64.msi"))
    };
    let mut bind = release.as_os_str().to_owned();
    bind.push("\\");
    let mut bindpath = std::ffi::OsString::from("bin=");
    bindpath.push(&bind);
    // The application icon (M5.9): the committed, generated assets\icon\perfy.ico, which the licence step
    // proves equal to a fresh build from the pinned PNGs.
    let mut icon_bindpath = std::ffi::OsString::from("icon=");
    icon_bindpath.push(repo.join("assets").join("icon").as_os_str());
    icon_bindpath.push("\\");
    let mut cmd = wix.command(&["build"], &temp);
    cmd.args(["-arch", "x64", "-d"])
        .arg(format!("Version={version}"))
        .arg("-d")
        .arg(format!("VcRuntimeMin={vc_search}"))
        .arg("-d")
        .arg(format!("VcRuntimeVersion={vc_min}"))
        .args(if options.test_variant {
            vec!["-d".to_owned(), format!("PerfyTestVariant={TEST_VARIANT}")]
        } else {
            Vec::new()
        })
        .arg("-bindpath")
        .arg(&bindpath)
        .arg("-bindpath")
        .arg(&icon_bindpath)
        .arg("-intermediatefolder")
        .arg(&obj)
        .args(["-pdbtype", "none", "-o"])
        .arg(&package)
        .arg(repo.join("installer").join("perfy.wxs"));
    let output = run_logged(cmd, "wix build")?;
    for code in wix_warnings(&output) {
        match ALLOWED_WIX_WARNINGS.iter().find(|(c, _)| *c == code) {
            Some((_, why)) => println!("msi: accepted {code}: {why}"),
            None => {
                return Err(format!(
                    "wix build warning {code} is not allow-listed:\n{output}"
                ));
            }
        }
    }

    step("5/7 ICE validation (wix msi validate)");
    let mut cmd = wix.command(&["msi", "validate"], &temp);
    cmd.arg("-intermediateFolder").arg(&temp);
    for (ice, _) in SUPPRESSED_ICES {
        cmd.args(["-sice", ice]);
    }
    cmd.arg(&package);
    let out = cmd.output().map_err(|e| format!("cannot run wix: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let errors = ice_codes(&text, "error");
    if !errors.is_empty() || !out.status.success() {
        return Err(format!("ICE validation failed:\n{text}"));
    }
    for (ice, why) in SUPPRESSED_ICES {
        println!("msi: suppressed {ice}: {why}");
    }
    for ice in ice_codes(&text, "warning") {
        match ALLOWED_ICE_WARNINGS.iter().find(|(c, _)| *c == ice) {
            Some((_, why)) => println!("msi: accepted {ice} warning: {why}"),
            None => return Err(format!("ICE warning {ice} is not allow-listed:\n{text}")),
        }
    }

    step("6/7 table lint, payload and golden tables");
    let linted = hex(&sha256(
        &std::fs::read(&package).map_err(|e| e.to_string())?,
    ));
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(&repo).args([
        "run",
        "--locked",
        "--offline",
        "--quiet",
        "--package",
        "perfy-broker",
        "--bin",
        "perfy-msi-lint",
        "--",
    ]);
    cmd.arg(&package)
        .arg("--release")
        .arg(&release)
        .arg("--golden")
        .arg(repo.join("installer").join("expected").join("tables.txt"))
        .arg("--work")
        .arg(msi_dir.join("lint"))
        .arg("--vcruntime-min")
        .arg(&vc_min)
        .arg("--vcruntime-search")
        .arg(&vc_search)
        .arg("--icon")
        .arg(repo.join("assets").join("icon").join("perfy.ico"))
        .arg("--pinned")
        .arg(format!(
            "{}={}",
            crate::presentmon::FILE_NAME,
            crate::presentmon::SHA256
        ));
    // M9.12: every pinned PawnIO file, checked on the packed bytes.
    for (name, _, sha) in crate::pawnio::FILES {
        cmd.arg("--pinned").arg(format!("{name}={sha}"));
    }
    if options.bless {
        cmd.arg("--bless");
    }
    let _ = std::fs::create_dir_all(msi_dir.join("lint"));
    if options.test_variant {
        // SG2-42: the release lint must refuse the test variant, by its marker.
        let out = cmd
            .output()
            .map_err(|e| format!("cannot run the lint: {e}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let refused: Vec<&str> = text
            .lines()
            .filter(|l| l.contains(TEST_VARIANT_REFUSAL))
            .collect();
        if out.status.success() || refused.is_empty() {
            return Err(format!(
                "the lint did not refuse the test-only package variant:\n{text}"
            ));
        }
        for line in refused {
            println!("msi: lint refused the variant as expected: {line}");
        }
        let bytes = std::fs::read(&package).map_err(|e| e.to_string())?;
        println!(
            "msi: test-only variant {} sha256 {} (no lint record: never staged as a package)",
            package.display(),
            hex(&sha256(&bytes))
        );
        return Ok(());
    }
    let status = cmd
        .status()
        .map_err(|e| format!("cannot run the lint: {e}"))?;
    if !status.success() {
        return Err("the MSI table lint failed".into());
    }

    step("7/7 hashes and the lint record for the staged install");
    let bytes = std::fs::read(&package).map_err(|e| e.to_string())?;
    let sha = hex(&sha256(&bytes));
    if sha != linted {
        return Err(format!(
            "the package changed while it was linted ({linted} before, {sha} after)"
        ));
    }
    // SG6D-F11 (SG6-10): no identifier of this machine or user in the package or in any file it carries; a package
    // that carries one gets no lint record, so `cargo xtask stage` refuses it.
    let ids = crate::leak::read_identifiers()?;
    let (leaks, checked) = crate::leak::check_artefacts(
        &leakcheck_inputs(&package, &release, &hashes),
        &msi_dir.join("leakcheck"),
        &ids,
    );
    println!(
        "msi: leakcheck of the package and the {} file(s) it binds: {} file(s), {} stream(s), {} cabinet(s) \
         holding {} file(s), {} finding(s)",
        hashes.len(),
        checked.files,
        checked.streams,
        checked.cabinets,
        checked.cabinet_files,
        leaks.len()
    );
    if !leaks.is_empty() {
        return Err(format!(
            "the package carries identifiers of this machine or user:\n  {}",
            leaks.join("\n  ")
        ));
    }
    let golden = std::fs::read(repo.join("installer").join("expected").join("tables.txt"))
        .map_err(|e| e.to_string())?;
    let name = package
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut pairs: Vec<(String, String)> = vec![
        ("package".into(), name.clone()),
        ("sha256".into(), sha.clone()),
        ("commit".into(), crate::msirecord::head(&repo)?),
        ("tree".into(), crate::msirecord::tree_state(&repo)?.into()),
        ("changelog".into(), changelog),
        (
            "lint".into(),
            if options.bless { "blessed" } else { "ok" }.into(),
        ),
        ("golden_sha256".into(), hex(&sha256(&golden))),
        ("vcruntime_min".into(), vc_min.clone()),
        // M4b.7: the broker in the package carries the Ryzen Master shim (checked in step 3).
        ("broker_features".into(), "rmsdk".into()),
        // M8: the bundled PresentMon release and its pinned SHA-256 (checked in steps 1, 3 and 6).
        (
            "presentmon".into(),
            format!(
                "{} {}",
                crate::presentmon::RELEASE,
                crate::presentmon::SHA256
            ),
        ),
        // M9.12: the bundled PawnIO module release (each file checked in steps 1, 3 and 6).
        (
            "pawnio_modules".into(),
            format!(
                "{} {}",
                crate::pawnio::RELEASE,
                crate::pawnio::ARCHIVE_SHA256
            ),
        ),
    ];
    for (file, hash) in &hashes {
        pairs.push((format!("payload {file}"), hash.clone()));
    }
    let record = crate::msirecord::path_for(&repo, &name);
    std::fs::write(&record, crate::msirecord::render(&pairs)?)
        .map_err(|e| format!("{}: {e}", record.display()))?;
    println!("msi: {} sha256 {sha}", package.display());
    println!("msi: lint record {}", record.display());
    Ok(())
}

pub fn run(args: &[String]) -> bool {
    match run_inner(args) {
        Ok(()) => {
            println!("msi: ok");
            true
        }
        Err(e) => {
            eprintln!("msi: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(cmd: &Command, name: &str) -> Option<String> {
        cmd.get_envs()
            .find(|(k, _)| *k == name)
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().into_owned())
    }

    /// Item 27: a release version (`--version`) needs a `CHANGELOG.md` entry.
    #[test]
    fn a_release_version_needs_a_changelog_entry_and_a_development_build_does_not() {
        let dir = std::env::temp_dir().join(format!("perfy-msi-changelog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            dir.join(crate::changelog::FILE),
            "# Changelog

## Unreleased

- Pending.

## 0.1.5 - 2026-10-02

- A.
- B.
- C.
",
        )
        .expect("write");
        let options = |version: Option<&str>, test_variant: bool| Options {
            version: version.map(str::to_owned),
            bless: false,
            test_variant,
        };
        assert_eq!(
            changelog_status(&dir, &options(Some("0.1.5"), false)).as_deref(),
            Ok("entry 0.1.5")
        );
        let refused = changelog_status(&dir, &options(Some("0.1.6"), false)).expect_err("no entry");
        assert!(refused.contains("no entry for version 0.1.6"), "{refused}");
        assert_eq!(
            changelog_status(&dir, &options(None, false)).as_deref(),
            Ok("none (development version)")
        );
        assert!(changelog_status(&dir, &options(Some("0.1.6"), true)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BC-285: the release build carries the package's version and short commit, which the binaries show.
    #[test]
    fn the_release_build_is_stamped_with_the_version_and_the_commit() {
        let stamp =
            Stamp::new("0.1.134", "6477df3c0ffee0123456789abcdef0123456789a").expect("stamp");
        let remap = crate::remap::config_args(&crate::remap::roots(r"C:\Users\a", "", "", ""))
            .expect("remap");
        let cmd = release_build(Path::new("."), Path::new("target"), &stamp, &remap);
        assert_eq!(
            (
                env_of(&cmd, PRODUCT_VERSION_ENV),
                env_of(&cmd, BUILD_COMMIT_ENV)
            ),
            (Some("0.1.134".to_owned()), Some("6477df3".to_owned()))
        );
        // SG6D-F11: the build gets the remapped paths and the PDB name.
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.ends_with(&remap), "{args:?}");
    }

    /// N3-SG6R-01: step 7 checks the package and the files it binds, never the release folder's build-only files
    /// (dep-info, PDBs, `deps`, `build`, `.fingerprint`), which hold the build's absolute paths and never ship;
    /// with the whole folder as input, every package build failed at step 7.
    #[test]
    fn the_leak_check_reads_the_package_and_its_bound_files_not_the_build_folder() {
        let dir = std::env::temp_dir().join(format!("perfy-msi-leak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let release = dir.join("release");
        for sub in ["deps", r"build\perfy-1a2b", r".fingerprint\perfy-1a2b"] {
            std::fs::create_dir_all(release.join(sub)).unwrap();
        }
        let path = b"C:\\Users\\AlicePerfy\\git\\Perfy\\crates\\perfy\\src\\main.rs";
        for build_only in [
            "perfy.d",
            "perfy.pdb",
            r"deps\perfy-1a2b.d",
            r"build\perfy-1a2b\root-output",
            r".fingerprint\perfy-1a2b\bin-perfy.json",
        ] {
            std::fs::write(release.join(build_only), path).unwrap();
        }
        let bound: Vec<(String, String)> = PAYLOAD
            .iter()
            .map(|stem| format!("{stem}.exe"))
            .chain([SETUP_DLL.to_owned()])
            .map(|file| (file, String::new()))
            .collect();
        for (file, _) in &bound {
            std::fs::write(release.join(file), b"MZ payload without a path").unwrap();
        }
        let package = dir.join("perfy-0.1.1-x64.msi");
        std::fs::write(&package, b"a package").unwrap();
        let ids = [crate::leak::Identifier {
            category: "user name".into(),
            value: "AlicePerfy".into(),
        }];
        let whole_folder = crate::leak::check_artefacts(
            &[package.clone(), release.clone()],
            &dir.join("w1"),
            &ids,
        );
        assert_eq!(
            whole_folder.0.len(),
            5,
            "the fixture's build-only files hold the path"
        );
        let inputs = leakcheck_inputs(&package, &release, &bound);
        let (found, checked) = crate::leak::check_artefacts(&inputs, &dir.join("w2"), &ids);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            (found, checked.files),
            (Vec::<String>::new(), 1 + bound.len())
        );
    }

    /// BC-285: the variables are set on the build's command only, never in xtask's own environment.
    #[test]
    fn the_stamp_variables_are_not_pinned_or_forbidden() {
        let names = [PRODUCT_VERSION_ENV, BUILD_COMMIT_ENV];
        assert!(
            names.iter().all(|n| {
                !crate::envpins::FORBIDDEN.contains(n)
                    && !crate::envpins::PINNED.iter().any(|(p, _)| p == n)
                    && !crate::envpins::FORBIDDEN_PREFIXES
                        .iter()
                        .any(|p| n.starts_with(p))
            }),
            "{names:?}"
        );
    }

    #[test]
    fn a_stamp_needs_a_package_version_and_a_hexadecimal_commit() {
        assert!(
            Stamp::new("0.1", "6477df3c0ffee").is_err()
                && Stamp::new("0.1.134", "6477DF3").is_err()
                && Stamp::new("0.1.134", "6477d").is_err()
        );
    }

    /// M8: the bundled files are copied only with their pinned hashes; a different executable is refused.
    #[test]
    fn a_bundled_executable_that_differs_from_the_pin_is_refused() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "perfy-xtask-msi-bundle-{}-{nanos}",
            std::process::id()
        ));
        let release = dir.join("release");
        std::fs::create_dir_all(&release).expect("release");
        let fake = dir.join(crate::presentmon::FILE_NAME);
        std::fs::write(&fake, b"MZ not the pinned file").expect("fake");
        let e = bundle_presentmon(&crate::repo_root(), &release, &fake).expect_err("refused");
        assert!(e.contains("differs from the pin"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M9.12: a module that differs from its pin is refused at the copy.
    #[test]
    fn a_pawnio_module_that_differs_from_its_pin_is_refused() {
        let dir = std::env::temp_dir().join(format!("perfy-xtask-pawnio-{}", std::process::id()));
        let modules = dir.join("modules");
        let release = dir.join("release");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&modules).expect("modules");
        std::fs::create_dir_all(&release).expect("release");
        for (name, _, _) in crate::pawnio::FILES {
            std::fs::write(modules.join(name), b"not the module").expect("write");
        }
        let e = bundle_pawnio(&release, &modules).expect_err("refused");
        assert!(e.contains("differs from the pin"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn development_versions_are_monotonic_and_in_range() {
        assert_eq!(dev_version("0.1.0", BUILD_EPOCH).unwrap(), "0.1.0");
        assert_eq!(
            dev_version("0.1.0", BUILD_EPOCH + 3 * 3600 + 59).unwrap(),
            "0.1.3"
        );
        let build = |hours: u64| -> u32 {
            let v = dev_version("0.1.0", BUILD_EPOCH + hours * 3600).unwrap();
            v.rsplit('.').next().unwrap().parse().unwrap()
        };
        assert!(build(100) > build(99) && build(99) > build(9));
        assert!(dev_version("1.0.0", BUILD_EPOCH).is_err());
        assert!(dev_version("0.1.0", BUILD_EPOCH + 65_536 * 3600).is_err());
        assert!(valid_version("0.1.65535"));
        assert!(!valid_version("0.1.65536"));
        assert!(!valid_version("256.0.0"));
        assert!(!valid_version("0.1"));
        assert!(!valid_version("0.1.x"));
    }

    #[test]
    fn the_test_variant_is_an_explicit_option_that_never_blesses() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(parse(&args(&["--test-variant"])).unwrap().test_variant);
        assert!(!parse(&args(&[])).unwrap().test_variant);
        assert!(parse(&args(&["--test-variant", "--bless"])).is_err());
    }

    #[test]
    fn ice_and_wix_output_is_classified() {
        let text = concat!(
            "x.msi : error WIX0204: ICE57: Component 'StartMenu' has ...\n",
            "x.msi : warning WIX1076: ICE61: This product should remove only older versions\n",
            "C:\\a.wxs(62) : warning WIX1149: ServiceConfig functionality is documented\n",
        );
        assert_eq!(ice_codes(text, "error"), ["ICE57"]);
        // A warning without an ICE code is kept whole, so it is reported as not allow-listed.
        let warnings = ice_codes(text, "warning");
        assert_eq!(warnings[0], "ICE61");
        assert!(warnings[1].contains("WIX1149"), "{warnings:?}");
        assert_eq!(wix_warnings(text), ["WIX1076", "WIX1149"]);
    }

    fn imports(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(d, f)| ((*d).to_owned(), (*f).to_owned()))
            .collect()
    }

    /// Regression (C2-F02, BC-21): the DLL check reads imported functions, not only DLL names. The imports of
    /// the built DLL pass (as listed at 2026-10-04); a denied function, a guarded one without a reason and a
    /// dbghelp import each fail.
    #[test]
    fn the_setup_dll_imports_are_checked_function_by_function() {
        let built = imports(&[
            ("KERNEL32.dll", "LoadLibraryA"),
            ("KERNEL32.dll", "GetEnvironmentVariableW"),
            ("KERNEL32.dll", "GetCurrentDirectoryW"),
            ("kernel32.dll", "LoadLibraryExW"),
            ("kernel32.dll", "GetProcAddress"),
            ("kernel32.dll", "GetModuleFileNameW"),
            ("msi.dll", "MsiGetMode"),
            ("advapi32.dll", "RegSetKeySecurity"),
        ]);
        assert_eq!(setup_function_problems(&built), Vec::<String>::new());
        for (dll, bad) in [
            ("KERNEL32.dll", "CreateProcessW"),
            ("KERNEL32.dll", "LoadLibraryW"),
            ("KERNEL32.dll", "GetTempPath2W"),
            ("KERNEL32.dll", "SetCurrentDirectoryW"),
            ("KERNEL32.dll", "ExpandEnvironmentStringsW"),
            ("KERNEL32.dll", "GetEnvironmentVariableA"),
            ("KERNEL32.dll", "LoadLibraryExA"),
            ("dbghelp.dll", "SymInitializeW"),
        ] {
            let found = setup_function_problems(&imports(&[(dll, bad)]));
            assert!(!found.is_empty(), "{bad} passed");
        }
        assert!(!SETUP_DLL_IMPORTS.iter().any(|d| d.starts_with("ole")));
    }

    /// M4b.7: `cargo xtask msi` refuses to build without the SDK headers, and refuses a broker that does not
    /// carry the shim (no C++ exception runtime import).
    #[test]
    fn the_rmsdk_build_input_and_the_shim_are_required() {
        let e = rmsdk_input(None).unwrap_err();
        assert!(e.contains("PERFY_RMSDK_DIR is not set"), "{e}");
        assert!(rmsdk_input(Some("".into())).is_err());
        assert!(rmsdk_input(Some(r"relative\sdk".into())).is_err());
        let here = std::env::current_exe().unwrap();
        let folder = here.parent().unwrap().as_os_str().to_owned();
        assert!(
            rmsdk_input(Some(folder))
                .unwrap_err()
                .contains("IPlatform.h")
        );
        let scratch = std::env::temp_dir().join(format!("perfy-test-rmsdk-{}", std::process::id()));
        std::fs::create_dir_all(scratch.join("include")).unwrap();
        std::fs::write(scratch.join("include").join("IPlatform.h"), b"").unwrap();
        assert_eq!(
            rmsdk_input(Some(scratch.clone().into_os_string())),
            Ok(scratch.clone())
        );
        std::fs::remove_dir_all(&scratch).unwrap();

        let shim = imports(&[
            ("KERNEL32.dll", "GetProcAddress"),
            ("VCRUNTIME140_1.dll", "__CxxFrameHandler4"),
        ]);
        assert!(rmsdk_build_problems(&shim).is_empty());
        let plain = imports(&[
            ("KERNEL32.dll", "GetProcAddress"),
            ("VCRUNTIME140.dll", "memcpy"),
        ]);
        assert!(rmsdk_build_problems(&plain)[0].contains("without feature rmsdk"));
    }

    /// This test binary is an executable with the C runtime imported: every DLL rule fires.
    #[test]
    fn an_executable_is_not_an_acceptable_setup_dll() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let found = dll_problems(&exe);
        assert!(found.iter().any(|p| p == "not a DLL"), "{found:?}");
        assert!(found.iter().any(|p| p.starts_with("exports")), "{found:?}");
    }
}
