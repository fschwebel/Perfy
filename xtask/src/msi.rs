//! `cargo xtask msi`: builds, validates, lints and audits the per-machine package (architecture.md §7.1, §7.8,
//! DD3 / DEC-83). Nothing is installed: Windows Installer is used only to validate (ICE, through WiX) and the
//! package is read only through `msi.dll` opened read-only.
//!
//! Steps:
//! 1. build-environment pins, the MSVC toolset and Windows SDK the linker uses against the versions recorded in
//!    `docs/security/tools.md` (`toolset::verify`, item 172: the VC runtime is linked into the executables,
//!    DEC-186; a mismatch is refused), then the WiX tool's per-use check (`tools::verified_wix`) and the bundled
//!    PresentMon executable (`presentmon::verified_presentmon`: size, SHA-256, Authenticode signer and thumbprint,
//!    M8); no VC runtime pin since DEC-186 (the executables link it statically); the committed third-party notices
//!    against what the package ships (`notices::current`, item 713; a file that differs is refused);
//! 2. a `--locked --offline` release build of the shipped binaries and of `perfy_setup.dll` in a fresh target
//!    folder (`target\msi\cargo`, emptied first); with `PERFY_RMSDK_DIR` set, `perfy-broker.exe` is built with
//!    feature `rmsdk` (the Ryzen Master shim compiled against the SDK headers under that folder) in a target folder
//!    of its own (`target\msi\cargo-rmsdk`), so the custom-action DLL keeps the default features, and copied into
//!    the release folder the package binds; without it (item 211, D-09: a PC without the AMD SDK headers, an Intel
//!    PC among them) the broker is built with the default features in the same build, its Ryzen Master source
//!    reports `BuiltWithoutFeature` and the package has no AMD CPU sensors through the SDK (the lint record says
//!    `broker_features: none`; the staged SDK steps refuse such a package);
//! 3. the hardening check of every payload executable (as `cargo xtask hardening`: image flags, imports
//!    within the allow-list of that binary, manifest, no test-double code) applied to the exact files the
//!    package carries, the rmsdk broker included (M0b5B-F03), plus the check that the broker carries the
//!    shim when it was built with it; and of the custom-action DLL: image flags, imports within its own allow-list and no C runtime
//!    DLL, exports exactly the entry points; the PresentMon executable (third-party, not hardened by Perfy's
//!    flags) and its licence text are copied into the release folder and must keep their pinned SHA-256; so are
//!    the three pinned PawnIO modules and their licence text (`pawnio::verified_modules`, M9.12) and the
//!    third-party notices, which must equal the text of step 1;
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
//! record says `changelog: none (development version)`. Before anything is built too, the build names every
//! built-in fact that ends within 60 days, with what follows and how to refresh it, and refuses a package with a fact
//! that has ended unless `--accept-ended <text>` gives a part of its name (`factdates`, item 724). `--bless` rewrites `installer/expected/tables.txt`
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

/// The payload executables (file name stems) and the custom-action DLL.
pub const PAYLOAD: [&str; 4] = ["perfy-collector", "perfy-agent", "perfy", "perfy-broker"];
pub const SETUP_DLL: &str = "perfy_setup.dll";

/// The build input of the broker's Ryzen Master shim (security-architecture.md §4): the folder of the
/// public Monitoring SDK that holds `include\IPlatform.h`. Read by `perfy-broker`'s build script only, never at
/// run time; `AMDRMSDKPATH` (another SDK flavour) is never read.
pub const RMSDK_ENV: &str = "PERFY_RMSDK_DIR";
/// The text a broker (or rm_probe) built with feature `rmsdk` carries (`SHIM_MARKER` in
/// `crates/perfy-broker/src/rmsdk.rs`): its presence shows the shim is linked. Since DEC-186 the C++ runtime is
/// linked into the executable, so no import shows it.
pub const RMSDK_MARKER: &str = "perfy-rmsdk-shim/1";

/// Review L4 of #148: the SHA-256 of every header of the public Monitoring SDK 3.1.1.5478 (`include\`, read on
/// 2026-11-06). The shim calls the SDK through C++ virtual tables, so a header of another flavour would shift
/// the slots silently (the layout `static_assert`s cover the records only); the release builds compile only
/// against these files.
pub const RMSDK_HEADERS: [(&str, &str); 7] = [
    (
        "DeviceType.h",
        "DF77B7A1B771677D2E8554A7A5E98E4D5A3E88FE89DE9A60643F40DE965FDFF1",
    ),
    (
        "GlobalDef.h",
        "BD45BC086DCF4CB9546AAFC24C5AE21F93AF7E3BBC5A69BD4A7D2BCC605263F2",
    ),
    (
        "IBIOSEx.h",
        "AA3CDCC846751A0C9F9C94E9CD48110C6A01E747FB7A4E4C63B98C8BB53DFCFA",
    ),
    (
        "ICPUEx.h",
        "ADFAC8B985FE33388B096EA8D1BE3B28D2DB3486BD9D7175DA7D5721AF0D141D",
    ),
    (
        "IDevice.h",
        "17AFCA48AFA974883AA2AD1CAB755C01904983ACC261E067AB4D1F1B0599AF42",
    ),
    (
        "IDeviceManager.h",
        "685D584E38C3D46ECEAFF580B1CFD67B2B67C965EBA7724B39A713675F816483",
    ),
    (
        "IPlatform.h",
        "25DA75F9B2F73B41A7EFFCC8F8108E776AAE88147660CFBF3F18D04769A4B7A2",
    ),
];

/// The headers of `include` that are missing or differ from `pins` (file name, upper-case SHA-256).
pub fn header_problems(include: &Path, pins: &[(&str, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    for (name, want) in pins {
        match std::fs::read(include.join(name)) {
            Ok(bytes) => {
                let got = hex(&sha256(&bytes));
                if !got.eq_ignore_ascii_case(want) {
                    out.push(format!("{name}: sha256 {got}, expected {want}"));
                }
            }
            Err(e) => out.push(format!("{name}: {e}")),
        }
    }
    out
}

/// The SDK folder for the rmsdk build, from the value of [`RMSDK_ENV`]: an absolute folder that holds
/// `include\IPlatform.h` and the pinned headers ([`RMSDK_HEADERS`]). A missing or other value stops `cargo xtask
/// msi` and `cargo xtask hardening --rmsdk-probe` before anything is built.
pub fn rmsdk_input(value: Option<std::ffi::OsString>) -> Result<PathBuf, String> {
    let dir = rmsdk_folder(value)?;
    let problems = header_problems(&dir.join("include"), &RMSDK_HEADERS);
    if !problems.is_empty() {
        return Err(format!(
            "{RMSDK_ENV}={} does not hold the public Monitoring SDK 3.1.1.5478 headers: {}",
            dir.display(),
            problems.join("; ")
        ));
    }
    Ok(dir)
}

/// The rmsdk build input of `cargo xtask msi` (item 211, D-09): unset builds the package's broker without
/// feature `rmsdk` (`None`); a value must be a valid [`rmsdk_input`], so a mistyped folder still stops the build.
pub fn rmsdk_choice(value: Option<std::ffi::OsString>) -> Result<Option<PathBuf>, String> {
    match value {
        None => Ok(None),
        Some(v) => rmsdk_input(Some(v)).map(Some),
    }
}

/// The broker's features in the lint record: `rmsdk` (the Ryzen Master shim) or `none`.
pub fn broker_features(sdk: Option<&Path>) -> &'static str {
    if sdk.is_some() { "rmsdk" } else { "none" }
}

/// [`rmsdk_input`] without the header pins: an absolute folder that holds `include\IPlatform.h`.
fn rmsdk_folder(value: Option<std::ffi::OsString>) -> Result<PathBuf, String> {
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

/// Problems when an executable does not carry the rmsdk shim (built without the feature).
pub fn rmsdk_build_problems(bytes: &[u8]) -> Vec<String> {
    let marker = RMSDK_MARKER.as_bytes();
    if bytes.windows(marker.len()).any(|w| w == marker) {
        Vec::new()
    } else {
        vec![format!(
            "does not contain {RMSDK_MARKER:?}: built without feature rmsdk (the Ryzen Master shim is missing)"
        )]
    }
}

/// The custom-action DLL's exports (`perfy-broker/src/setup/lib.rs`), sorted as in the export table.
pub const SETUP_EXPORTS: [&str; 15] = [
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
    "PerfyServicesRollback",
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
pub const ALLOWED_ICE_WARNINGS: [(&str, &str); 3] = [
    (
        "ICE61",
        "AllowSameVersionUpgrades: development builds of the same commit (a rebuild, or a build with uncommitted \
         changes) share a version, the month's commit count (item 287), and must still upgrade",
    ),
    (
        "ICE69",
        "the Start-menu shortcut's component references perfy.exe of another component of the same feature (Core)",
    ),
    (
        "ICE86",
        "AdminUser on purpose (211c, MSI-T25): Privileged is set for a standard user's maintenance of this \
         per-machine package, which Windows Installer runs elevated; where User Account Control is off, AdminUser \
         tells that the user is not an administrator, and the maintenance page and PerfyRefuseStandardUserChange \
         refuse that user's changes (where it is on, Windows Installer itself asks for an administrator, 716)",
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

/// 2026-10-01T00:00:00Z: the epoch of the build numbers before item 226 (`0.1.<hours since it>`, up to 0.1.1007).
#[cfg(test)]
const BUILD_EPOCH: u64 = 1_790_812_800;

/// The release and development version (item 226, decided 2026-11-12; item 287, 2026-11-15):
/// `0.<months since 2026-09>.<n>`, the UTC month of `month_secs` (the packaged commit's committer date, R475-F7):
/// November 2026 is 0.2, December 0.3, and so on; `<n>` is `commits`, the number of commits of that month reachable
/// from the packaged commit ([`commits_this_month`]), so the version says how far into the month's work a package
/// is, restarts with each month and never shows a build time. Before 287,
/// `<n>` was the month's release number (0.2.1 to 0.2.5). `workspace` must be a `0.<minor>.<patch>` version (its
/// numbers are not used). At most 0.255.65535: in 2047, or 65 535 commits in a month.
pub fn dev_version(workspace: &str, month_secs: u64, commits: u32) -> Result<String, String> {
    let mut parts = workspace.split('.');
    let (Some("0"), Some(_), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!(
            "workspace version {workspace} is not 0.<minor>.<patch>"
        ));
    };
    let (year, month, _) = crate::changelog::civil(month_secs);
    let minor = (year - 2026) * 12 + month - 9;
    if !(1..=255).contains(&minor) {
        return Err("the version is out of the Windows Installer range".into());
    }
    if commits > 65_535 {
        return Err("the commit count of this month is out of the Windows Installer range".into());
    }
    Ok(format!("0.{minor}.{commits}"))
}

/// The commits reachable from `HEAD` whose committer date falls in the UTC month of `month_secs` (287): `git rev-list
/// --count --since=<the month's first second> HEAD`.
pub fn commits_this_month(repo: &Path, month_secs: u64) -> Result<u32, String> {
    refuse_shallow(repo)?;
    let (year, month, _) = crate::changelog::civil(month_secs);
    let since = format!("--since={year:04}-{month:02}-01T00:00:00Z");
    let out = crate::gitcmd::git(repo)
        .args(["rev-list", "--count", &since, "HEAD"])
        .output()
        .map_err(|e| format!("git rev-list: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-list: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u32>()
        .map_err(|e| format!("git rev-list count: {e}"))
}

/// Item 437: refuses a shallow clone. Its history stops at the clone's depth, so [`commits_this_month`] counts too
/// few commits and the version reads as an earlier release: a package rebuilt from a `git clone --depth 1` of the
/// published tree was numbered 0.2.1, the number of the release of 2026-11-12.
pub fn refuse_shallow(repo: &Path) -> Result<(), String> {
    let out = crate::gitcmd::git(repo)
        .args(["rev-parse", "--is-shallow-repository"])
        .output()
        .map_err(|e| format!("git rev-parse: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-parse: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if String::from_utf8_lossy(&out.stdout).trim() == "true" {
        return Err("this checkout is a shallow clone, so the month's commit count, and with it the version, would \
                    be wrong (it would read as an earlier release); fetch the full history first: git fetch \
                    --unshallow"
            .to_owned());
    }
    Ok(())
}

/// The committer date of `HEAD`, in seconds since the Unix epoch (`git log -1 --format=%ct HEAD`).
pub fn head_commit_secs(repo: &Path) -> Result<u64, String> {
    let out = crate::gitcmd::git(repo)
        .args(["log", "-1", "--format=%ct", "HEAD"])
        .output()
        .map_err(|e| format!("git log: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git log: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .parse::<u64>()
        .map_err(|e| format!("git log committer date {:?}: {e}", text.trim()))
}

/// [`dev_version`] of the packaged commit, the repository's `HEAD`: the month of HEAD's committer date and the number
/// of that month's commits reachable from HEAD. R475-F7: the month was the build clock's, so a package of a November
/// commit built in December was numbered 0.3.0 and installed over every November package as an upgrade; with the
/// commit's own month a rebuild of an older commit gets the number that commit had, and the Upgrade table's
/// downgrade check refuses it over a newer package.
pub fn dev_version_in(repo: &Path, workspace: &str) -> Result<String, String> {
    let month = head_commit_secs(repo)?;
    dev_version(workspace, month, commits_this_month(repo, month)?)
}

/// The heading of a release whose "Prepare" commit (the one that adds the heading) is still to come (287): that
/// commit is dated when it is made, so the month is `now_secs`'s and the count is HEAD's commits of that month plus
/// one; `cargo xtask msi` at the "Prepare" commit then gives the same number ([`dev_version_in`]).
pub fn prepare_version_in(repo: &Path, workspace: &str, now_secs: u64) -> Result<String, String> {
    let commits = commits_this_month(repo, now_secs)?
        .checked_add(1)
        .ok_or("the commit count overflows")?;
    dev_version(workspace, now_secs, commits)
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
    /// Item 724: parts of the names of the facts that have ended and stay as they are.
    accept_ended: Vec<String>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        version: None,
        bless: false,
        test_variant: false,
        accept_ended: Vec::new(),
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
            "--accept-ended" => {
                let name = it
                    .next()
                    .filter(|n| !n.trim().is_empty() && !n.starts_with("--"))
                    .ok_or("--accept-ended needs a part of the fact's name")?;
                o.accept_ended.push(name.clone());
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
/// binds. Without the SDK headers (`sdk` `None`, D-09) the broker is built with the default features in `target`.
fn build(
    repo: &Path,
    target: &Path,
    rmsdk_target: &Path,
    sdk: Option<&Path>,
    stamp: &Stamp,
) -> Result<PathBuf, String> {
    fresh(target)?;
    fresh(rmsdk_target)?;
    let remap = crate::remap::release_config(repo)?;
    let mut cmd = release_build(repo, target, stamp, &remap);
    for p in ["perfy-collector", "perfy-agent", "perfy", "perfy-broker"] {
        cmd.args(["--package", p]);
    }
    for b in PAYLOAD
        .iter()
        .filter(|b| **b != "perfy-broker" || sdk.is_none())
    {
        cmd.args(["--bin", b]);
    }
    cmd.arg("--lib");
    let status = cmd.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("the release build failed".into());
    }
    let release = target.join(crate::inventory::TARGET).join("release");
    let Some(sdk) = sdk else {
        return Ok(release);
    };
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

/// The third-party notices (item 713), copied from the repository into the release folder the package binds. Refuses
/// a copy that is not `text`, the notices checked at the start of the build (the copy is read again).
pub fn bundle_notices(repo: &Path, release: &Path, text: &str) -> Result<(String, String), String> {
    let name = crate::notices::FILE;
    let (from, to) = (repo.join(name), release.join(name));
    if to.exists() {
        return Err(format!("{} exists before the copy", to.display()));
    }
    std::fs::copy(&from, &to)
        .map_err(|e| format!("{} to {}: {e}", from.display(), to.display()))?;
    let bytes = std::fs::read(&to).map_err(|e| format!("{}: {e}", to.display()))?;
    if bytes != text.as_bytes() {
        return Err(format!("{name} changed during the build: build again"));
    }
    Ok((name.to_owned(), hex(&sha256(&bytes))))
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

fn audit_binaries(release: &Path, rmsdk: bool) -> Result<Vec<(String, String)>, String> {
    let mut hashes = Vec::new();
    let mut problems = Vec::new();
    for stem in PAYLOAD {
        let file = format!("{stem}.exe");
        match std::fs::read(release.join(&file)) {
            Ok(bytes) => {
                let mut found = hardening::exe_problems(stem, &bytes, hardening::binary_dlls(stem));
                if stem == "perfy-broker" && rmsdk {
                    found.extend(rmsdk_build_problems(&bytes));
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
    // Item 724: the test-only variant is never installed as a package.
    if !options.test_variant {
        let facts = crate::factdates::read(&repo)?;
        for line in crate::factdates::judge(&facts, crate::facts::today(), &options.accept_ended)? {
            println!("msi: {line}");
        }
    }
    let msi_dir = repo.join("target").join("msi");
    std::fs::create_dir_all(&msi_dir).map_err(|e| e.to_string())?;

    step("1/7 WiX tool and the rmsdk build input");
    let sdk = rmsdk_choice(std::env::var_os(RMSDK_ENV))?;
    match &sdk {
        Some(_) => println!(
            "msi: perfy-broker is built with feature rmsdk ({RMSDK_ENV} holds the SDK headers)"
        ),
        None => println!(
            "msi: {RMSDK_ENV} is not set: perfy-broker is built WITHOUT feature rmsdk, so this package reads no AMD \
             CPU sensors through the Ryzen Master Monitoring SDK (About's Sources table reports the source as built \
             without it; the lint record says broker_features: none). Set {RMSDK_ENV} to the SDK folder that holds \
             include\\IPlatform.h for a package with them."
        ),
    }
    // Item 172: the VC runtime is linked in (DEC-186), so the toolset that builds it is checked first.
    let used = crate::toolset::verify(&repo)?;
    println!(
        "msi: MSVC toolset {} and Windows SDK {} are the versions recorded in docs/security/tools.md",
        used.msvc, used.sdk
    );
    let wix = tools::verified_wix()?;
    println!(
        "msi: WiX {} verified, runs on .NET {}",
        wix.version()?,
        wix.runtime
    );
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
    let notices = crate::notices::current(&repo)?;
    println!("msi: {} names what the package ships", crate::notices::FILE);

    // R475-F1: the commit and the state of the build inputs at the start, compared with the end's before the record
    // is written.
    let before = crate::msirecord::Provenance::read(&repo)?;
    let version = match options.version {
        Some(v) => v,
        None => dev_version_in(&repo, env!("CARGO_PKG_VERSION"))?,
    };
    let stamp = Stamp::new(&version, &before.commit)?;
    step(&format!(
        "2/7 release build in a fresh target folder, stamped {} ({}), build inputs {}",
        stamp.version, stamp.commit, before.tree
    ));
    let release = build(
        &repo,
        &msi_dir.join("cargo"),
        &msi_dir.join("cargo-rmsdk"),
        sdk.as_deref(),
        &stamp,
    )?;

    step("3/7 hardening of the payload and of the custom-action DLL");
    let mut hashes = audit_binaries(&release, sdk.is_some())?;
    hashes.extend(bundle_presentmon(&repo, &release, &presentmon)?);
    hashes.extend(bundle_pawnio(&release, &pawnio_modules)?);
    let notices = bundle_notices(&repo, &release, &notices)?;
    hashes.push(notices.clone());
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
    // Item 713: the notices, of step 3's SHA-256, are in the package.
    cmd.arg("--pinned")
        .arg(format!("{}={}", notices.0, notices.1));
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
    // BC-3208: the private terms too; `check_artefacts` leaves out the document-only ones.
    let ids = crate::leak::read_identifiers_and_terms()?;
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
    // R475-F1: the record names the commit and the tree state only when both are the start's (the binaries carry the
    // start's commit). A blessed build rewrites the golden tables, so its tree may change; its record is never staged
    // (`lint: blessed`), and the change is only reported.
    let after = crate::msirecord::Provenance::read(&repo)?;
    let changed = crate::msirecord::provenance_problems(&before, &after, &stamp.commit);
    if !changed.is_empty() {
        if !options.bless {
            return Err(format!(
                "no lint record is written: the package is not bound to one commit and tree state:\n  {}",
                changed.join("\n  ")
            ));
        }
        for problem in &changed {
            println!("msi: blessed build: {problem}");
        }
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
        ("commit".into(), after.commit.clone()),
        ("tree".into(), after.tree.into()),
        ("changelog".into(), changelog),
        (
            "lint".into(),
            if options.bless { "blessed" } else { "ok" }.into(),
        ),
        ("golden_sha256".into(), hex(&sha256(&golden))),
        // M4b.7: the broker in the package carries the Ryzen Master shim (checked in step 3); `none` without the
        // SDK headers (item 211, D-09).
        (
            "broker_features".into(),
            broker_features(sdk.as_deref()).into(),
        ),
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
    use std::time::{SystemTime, UNIX_EPOCH};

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
            accept_ended: Vec::new(),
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

    /// Item 713: the notices are bound into the package only when they are the text checked at the start, and never
    /// over a file that is there already.
    #[test]
    fn notices_that_changed_during_the_build_are_refused() {
        let dir = std::env::temp_dir().join(format!("perfy-xtask-notices-{}", std::process::id()));
        let (repo, release) = (dir.join("repo"), dir.join("release"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&repo).expect("repo");
        std::fs::create_dir_all(&release).expect("release");
        std::fs::write(repo.join(crate::notices::FILE), "notices\n").expect("write");
        let (name, sha) = bundle_notices(&repo, &release, "notices\n").expect("copied");
        assert_eq!(name, "THIRD-PARTY-NOTICES.txt");
        assert_eq!(sha, hex(&sha256(b"notices\n")));
        let e = bundle_notices(&repo, &release, "notices\n").expect_err("there already");
        assert!(e.contains("exists before the copy"), "{e}");
        std::fs::remove_file(release.join(crate::notices::FILE)).expect("remove");
        let e = bundle_notices(&repo, &release, "other notices\n").expect_err("changed");
        assert!(e.contains("changed during the build"), "{e}");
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

    /// Item 287: `0.<months since 2026-09>.<n>`, `<n>` the month's commit count; the hour does not show; a new month
    /// gives a higher version whatever the count; always newer than 0.1.1007 and than the releases 0.2.1 to 0.2.5
    /// numbered before 287 (November 2026 had 603 commits at 0.2.5's package commit).
    #[test]
    fn versions_are_the_month_and_the_months_commit_count() {
        // 2026-11-01T00:00Z is 31 days after 2026-10-01.
        let nov = BUILD_EPOCH + 31 * 86_400;
        assert_eq!(dev_version("0.1.0", nov, 624).unwrap(), "0.2.624");
        // The first and the last second of the month give the same version for the same count.
        assert_eq!(
            dev_version("0.1.0", nov + 30 * 86_400 - 1, 624).unwrap(),
            "0.2.624"
        );
        assert_eq!(dev_version("0.1.0", nov + 30 * 86_400, 3).unwrap(), "0.3.3");
        let key = |v: &str| -> (u32, u32) {
            let mut p = v.split('.').skip(1).map(|x| x.parse::<u32>().unwrap());
            (p.next().unwrap(), p.next().unwrap())
        };
        assert!(key(&dev_version("0.1.0", nov, 0).unwrap()) > (1, 1007));
        assert!(key(&dev_version("0.1.0", nov, 603).unwrap()) > (2, 5));
        assert!(
            key(&dev_version("0.1.0", nov + 30 * 86_400, 0).unwrap())
                > key(&dev_version("0.1.0", nov, 65_535).unwrap())
        );
        assert!(dev_version("1.0.0", nov, 1).is_err());
        assert!(dev_version("0.1.0", BUILD_EPOCH - 31 * 86_400, 1).is_err());
        assert!(dev_version("0.1.0", nov, 65_536).is_err());
        assert!(valid_version("0.1.65535"));
        assert!(!valid_version("0.1.65536"));
        assert!(!valid_version("256.0.0"));
        assert!(!valid_version("0.1"));
        assert!(!valid_version("0.1.x"));
    }

    /// Runs git in `dir` with a fixed test identity, no signing and no hooks; `date` sets the author and committer
    /// dates.
    fn git_at(dir: &Path, args: &[&str], date: Option<&str>) {
        let mut cmd = crate::gitcmd::git(dir);
        cmd.args([
            "-c",
            "user.name=Version Test",
            "-c",
            "user.email=version-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=",
        ])
        .args(args);
        if let Some(d) = date {
            cmd.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
        }
        assert!(cmd.output().expect("git").status.success(), "{args:?}");
    }

    /// A new scratch repository `perfy-<label>-<pid>` with one empty commit per date, oldest first.
    fn repo_with_commits(label: &str, dates: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("perfy-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create");
        git_at(&dir, &["init", "-q"], None);
        for (i, date) in dates.iter().enumerate() {
            git_at(
                &dir,
                &["commit", "-q", "--allow-empty", "-m", &format!("c{i}")],
                Some(date),
            );
        }
        dir
    }

    /// Item 287: the count is the commits of the version's UTC month reachable from HEAD, by committer date: two of
    /// three in November, none in December; the "Prepare" heading counts one more.
    #[test]
    fn the_commit_count_is_the_months_commits_reachable_from_head() {
        let dir = repo_with_commits(
            "version",
            &[
                "2026-10-31T23:59:59Z",
                "2026-11-01T00:00:00Z",
                "2026-11-15T12:00:00Z",
            ],
        );
        // 2026-11-01T00:00Z is 31 days after 2026-10-01.
        let nov = BUILD_EPOCH + 31 * 86_400;
        assert_eq!(commits_this_month(&dir, nov + 14 * 86_400).unwrap(), 2);
        assert_eq!(commits_this_month(&dir, nov + 30 * 86_400).unwrap(), 0);
        assert_eq!(dev_version_in(&dir, "0.1.0").unwrap(), "0.2.2");
        assert_eq!(
            prepare_version_in(&dir, "0.1.0", nov + 14 * 86_400).unwrap(),
            "0.2.3"
        );
        // Item 437: a shallow clone of the same history (one commit) is refused, not counted as 0.2.1.
        let shallow =
            std::env::temp_dir().join(format!("perfy-version-shallow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&shallow);
        let url = format!("file:///{}", dir.to_string_lossy().replace('\\', "/"));
        let parent = std::env::temp_dir();
        git_at(
            &parent,
            &[
                "clone",
                "-q",
                "--depth",
                "1",
                &url,
                &shallow.to_string_lossy(),
            ],
            None,
        );
        let refused = commits_this_month(&shallow, nov + 14 * 86_400).unwrap_err();
        assert!(refused.contains("shallow clone"), "{refused}");
        let _ = std::fs::remove_dir_all(&shallow);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression (R475-F7): the version of a development package is the packaged commit's, whatever month it is
    /// built in. A November commit rebuilt in December stays 0.2.2 (the build clock's month made it 0.3.0, which
    /// installed over every November package as an upgrade); the December commit after it is 0.3.1, so the older
    /// rebuild is lower and the Upgrade table's downgrade check refuses it over the newer package.
    #[test]
    fn a_package_of_an_older_commit_keeps_that_commits_month() {
        let dir = repo_with_commits(
            "version-month",
            &[
                "2026-10-31T12:00:00Z",
                "2026-11-02T12:00:00Z",
                "2026-11-30T12:00:00Z",
                "2026-12-01T12:00:00Z",
            ],
        );
        assert_eq!(dev_version_in(&dir, "0.1.0").unwrap(), "0.3.1");
        git_at(&dir, &["checkout", "-q", "--detach", "HEAD~1"], None);
        assert_eq!(dev_version_in(&dir, "0.1.0").unwrap(), "0.2.2");
        git_at(&dir, &["checkout", "-q", "--detach", "HEAD~2"], None);
        assert_eq!(dev_version_in(&dir, "0.1.0").unwrap(), "0.1.1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_test_variant_is_an_explicit_option_that_never_blesses() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(parse(&args(&["--test-variant"])).unwrap().test_variant);
        assert!(!parse(&args(&[])).unwrap().test_variant);
        assert!(parse(&args(&["--test-variant", "--bless"])).is_err());
        // Item 724: each fact that has ended is accepted by name.
        let named = parse(&args(&["--accept-ended", "EVGA", "--accept-ended", "NZXT"])).unwrap();
        assert_eq!(named.accept_ended, ["EVGA", "NZXT"]);
        assert!(parse(&args(&["--accept-ended"])).is_err());
        assert!(parse(&args(&["--accept-ended", "--bless"])).is_err());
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
    fn without_the_sdk_headers_the_broker_is_built_without_rmsdk() {
        // Item 211 (D-09): an unset PERFY_RMSDK_DIR plans a package without the shim; a set but wrong value still
        // stops the build.
        assert_eq!(rmsdk_choice(None), Ok(None));
        assert_eq!(broker_features(None), "none");
        assert!(rmsdk_choice(Some("".into())).is_err());
        assert!(rmsdk_choice(Some(r"relative\sdk".into())).is_err());
        assert_eq!(broker_features(Some(Path::new(r"C:\SDK"))), "rmsdk");
    }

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
            rmsdk_folder(Some(scratch.clone().into_os_string())),
            Ok(scratch.clone())
        );
        // Review L4 of #148: a folder with other headers is refused, each differing file named.
        let e = rmsdk_input(Some(scratch.clone().into_os_string())).unwrap_err();
        assert!(e.contains("IPlatform.h: sha256 E3B0C442"), "{e}");
        assert!(e.contains("ICPUEx.h: "), "{e}");
        std::fs::write(scratch.join("include").join("a.h"), b"abc").unwrap();
        let abc = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert!(header_problems(&scratch.join("include"), &[("a.h", abc)]).is_empty());
        assert_eq!(
            header_problems(&scratch.join("include"), &[("a.h", &abc.replace('B', "C"))]).len(),
            1
        );
        std::fs::remove_dir_all(&scratch).unwrap();

        assert!(rmsdk_build_problems(b"MZ...perfy-rmsdk-shim/1...").is_empty());
        assert!(
            rmsdk_build_problems(b"MZ...perfy-rmsdk-shim/...")[0].contains("without feature rmsdk")
        );
        // The marker is the broker's: a rename on one side only would fail every package build.
        let source = include_str!("../../crates/perfy-broker/src/rmsdk.rs");
        assert!(source.contains(&format!(
            "pub const SHIM_MARKER: &str = \"{RMSDK_MARKER}\";"
        )));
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
