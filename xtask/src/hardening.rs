//! Release hardening check: every shipped executable must be built with ASLR (high entropy), NX,
//! Control Flow Guard and CET compatibility, and may import only allow-listed DLLs (no network DLLs).

use crate::pe::{
    DYNAMIC_BASE, GUARD_CF, HIGH_ENTROPY_VA, LOAD_LIBRARY_SEARCH_SYSTEM32, NX_COMPAT, Pe,
};

pub const BINARIES: &[&str] = &[
    "perfy-collector",
    "perfy-broker",
    "perfy-agent",
    "perfy",
    "perfy-probe",
    "rm_probe",
];

/// System DLLs allowed for one binary only, beyond [`ALLOWED_DLLS`]: the APIs of its sources.
pub const BINARY_DLLS: &[(&str, &[&str])] = &[
    (
        // Native providers (PDH, D3DKMT in gdi32, configuration manager notifications, IP Helper, WLAN),
        // suspend and resume notifications (powrprof), pipe security, tokens and the PresentMon ETW session stop
        // (advapi32); M8: the Authenticode check of the PresentMon executable before every start (wintrust,
        // crypt32; security-architecture.md section 3 step 5); G-01 (item 409): the System log read through the
        // local event log service (wevtapi, `perfy_win::systemlog`).
        "perfy-collector",
        &[
            "pdh.dll",
            "gdi32.dll",
            "cfgmgr32.dll",
            "iphlpapi.dll",
            "wlanapi.dll",
            "powrprof.dll",
            "advapi32.dll",
            "wintrust.dll",
            "crypt32.dll",
            "wevtapi.dll",
        ],
    ),
    (
        // M0b probe: PDH, D3DKMT (gdi32), configuration manager, IP Helper, WLAN, power mode, token.
        "perfy-probe",
        &[
            "pdh.dll",
            "gdi32.dll",
            "cfgmgr32.dll",
            "iphlpapi.dll",
            "wlanapi.dll",
            "powrprof.dll",
            "advapi32.dll",
        ],
    ),
    (
        // M5.0.2 UI (eframe glow, winit, accesskit, arboard), measured on the release build: windows and
        // input (user32, imm32), GDI and OpenGL (gdi32, opengl32), DWM and visual styles (dwmapi, uxtheme),
        // UI Automation and COM for AccessKit (uiautomationcore, combase, ole32, oleaut32), drag and drop
        // and shell paths (shell32), token and registry reads (advapi32). DEC-248 (item 431): the hardware report
        // reads the broker's chip IDs event through the local event log service (wevtapi, `perfy_win::systemlog`).
        // All resolve from System32 (DependentLoadFlags 0x800); no network DLL.
        "perfy",
        &[
            "user32.dll",
            "imm32.dll",
            "gdi32.dll",
            "opengl32.dll",
            "dwmapi.dll",
            "uxtheme.dll",
            "uiautomationcore.dll",
            "combase.dll",
            "ole32.dll",
            "oleaut32.dll",
            "shell32.dll",
            "advapi32.dll",
            "wevtapi.dll",
        ],
    ),
    (
        // M3b.14 MSI table lint (development tool, not shipped): msi.dll opened read-only, SDDL parsing and
        // account lookups of perfy-win (advapi32).
        "perfy-msi-lint",
        &["msi.dll", "advapi32.dll"],
    ),
    (
        // M4b broker and its Ryzen Master helper (`--helper rmsdk`, same executable): pipe security, tokens,
        // privileges, SCM and registry reads (advapi32), vendor signature checks (wintrust, crypt32), the C++
        // exception runtime of the rmsdk shim (feature `rmsdk` only). Never ole32, user32, gdi32 or win32u:
        // they keep the broker's import surface small and a Win32k disable possible (BC-76; the broker does not
        // disable Win32k since SG3B-F02); the helper's COM preset resolves ole32 at run time (`perfy_win::comsec`).
        "perfy-broker",
        &["advapi32.dll", "wintrust.dll", "crypt32.dll"],
    ),
    (
        // M4a agent (measured on the release build): its session window, foreground window and input idle
        // (user32), token, registry and pipe security (advapi32), the ADLX runtime's catalog signature check
        // (wintrust, crypt32). The shell property read resolves ole32, propsys and shell32 from System32 at run
        // time (perfy_win::shellprop), so none is imported. M9.9: the Kraken cooler's HID interface (hid.dll for
        // its attributes and capabilities, cfgmgr32.dll to list the HID interfaces).
        "perfy-agent",
        &[
            "user32.dll",
            "advapi32.dll",
            "wintrust.dll",
            "crypt32.dll",
            "hid.dll",
            "cfgmgr32.dll",
        ],
    ),
    (
        // M0b.5 Ryzen Master probe: RAPL (pdh), SCM queries and token (advapi32), vendor signature checks
        // (wintrust, crypt32). No ole32: the COM security preset resolves it at run time since M4b (SG3B-F12).
        "rm_probe",
        &["pdh.dll", "advapi32.dll", "wintrust.dll", "crypt32.dll"],
    ),
];

/// The extra DLLs allowed for the executable named `name`.
pub fn binary_dlls(name: &str) -> &'static [&'static str] {
    BINARY_DLLS
        .iter()
        .find(|(bin, _)| *bin == name)
        .map_or(&[], |(_, dlls)| dlls)
}

/// DLLs that no Perfy executable may import (Perfy has no network access by design).
pub const FORBIDDEN_DLLS: &[&str] = &[
    "ws2_32.dll",
    "wsock32.dll",
    "winhttp.dll",
    "wininet.dll",
    "urlmon.dll",
    "dnsapi.dll",
    "webio.dll",
];

/// System DLLs any Perfy executable may import (Rust standard library). No VC runtime DLL (`vcruntime140*`,
/// `msvcp140*`): it is linked into every executable (DEC-186), and the Universal CRT comes through its API sets.
pub const ALLOWED_DLLS: &[&str] = &["kernel32.dll", "ntdll.dll", "bcryptprimitives.dll"];

/// Prefixes of Windows API-set DLL names that are allowed (resolved by the loader to System32 DLLs).
pub const ALLOWED_PREFIXES: &[&str] = &["api-ms-win-crt-", "api-ms-win-core-"];

/// Additionally allowed in the elevated test executables only: the libtest harness resolves the home
/// folder through `userenv.dll`.
pub const TEST_ALLOWED_DLLS: &[&str] = &["userenv.dll"];

/// Returns the problems of one executable's imports (`extra`: further allowed DLL names, lower case).
pub fn import_problems(dlls: &[String], extra: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for dll in dlls {
        let lower = dll.to_ascii_lowercase();
        if FORBIDDEN_DLLS.contains(&lower.as_str()) {
            out.push(format!("imports forbidden {lower}"));
        } else if !ALLOWED_DLLS.contains(&lower.as_str())
            && !extra.contains(&lower.as_str())
            && !ALLOWED_PREFIXES.iter().any(|p| lower.starts_with(p))
        {
            out.push(format!("imports {lower}, which is not on the allow-list"));
        }
    }
    out
}

/// Returns the problems of one executable (empty when it passes).
pub fn image_problems(bytes: &[u8], extra_dlls: &[&str]) -> Vec<String> {
    let pe = match Pe::parse(bytes) {
        Ok(pe) => pe,
        Err(e) => return vec![format!("unreadable image: {e}")],
    };
    let mut out = Vec::new();
    for (flag, name) in [
        (DYNAMIC_BASE, "DYNAMIC_BASE"),
        (HIGH_ENTROPY_VA, "HIGH_ENTROPY_VA"),
        (NX_COMPAT, "NX_COMPAT"),
        (GUARD_CF, "GUARD_CF"),
    ] {
        if !pe.has(flag) {
            out.push(format!("missing {name}"));
        }
    }
    match pe.cet_compatible() {
        Ok(true) => {}
        Ok(false) => out.push("missing CETCOMPAT".to_owned()),
        Err(e) => out.push(format!("unreadable debug directory: {e}")),
    }
    // SG1-F10: static imports resolve from System32 only.
    match pe.dependent_load_flags() {
        Ok(f) if f & LOAD_LIBRARY_SEARCH_SYSTEM32 != 0 => {}
        Ok(f) => out.push(format!(
            "DependentLoadFlags {f:#x} lacks LOAD_LIBRARY_SEARCH_SYSTEM32 (/DEPENDENTLOADFLAG:0x800)"
        )),
        Err(e) => out.push(format!("unreadable load configuration: {e}")),
    }
    match pe.imported_dlls() {
        Ok(dlls) => out.extend(import_problems(&dlls, extra_dlls)),
        Err(e) => out.push(format!("unreadable import tables: {e}")),
    }
    out
}

/// The executable name of a payload file in lower case, without its `.exe` extension. Windows names are
/// case-insensitive, so `Perfy-Probe.EXE` gets the checks of `perfy-probe` (the manifest check of a shipped
/// name included).
pub fn payload_stem(file_name: &str) -> String {
    let lower = file_name.to_ascii_lowercase();
    match lower.strip_suffix(".exe") {
        Some(stem) if !stem.is_empty() => stem.to_owned(),
        _ => lower,
    }
}

/// Further allowed DLLs for a payload executable: the elevated test list for the `perfy-elevated-tests`
/// binaries, the per-binary list for a shipped name, nothing otherwise.
pub fn payload_extra_dlls(file_name: &str) -> &'static [&'static str] {
    let stem = payload_stem(file_name);
    if stem.starts_with("perfy_elevated_tests") {
        TEST_ALLOWED_DLLS
    } else {
        binary_dlls(&stem)
    }
}

/// The checks `cargo xtask hardening` applies to one executable, for a staged payload file (SG1-F03): the
/// image flags, the imports against the allow-list of that binary and its embedded manifest.
pub fn payload_problems(file_name: &str, bytes: &[u8]) -> Vec<String> {
    exe_problems(
        &payload_stem(file_name),
        bytes,
        payload_extra_dlls(file_name),
    )
}

/// All checks of one executable named `stem`: image flags, imports (`extra`: its further allowed DLLs),
/// the embedded manifest, the application icon (M5.9) and test-double code. Used by `cargo xtask hardening` and by the stage-time
/// payload check.
pub fn exe_problems(stem: &str, bytes: &[u8], extra: &[&str]) -> Vec<String> {
    let mut out = image_problems(bytes, extra);
    out.extend(crate::manifests::image_manifest_problems(stem, bytes));
    out.extend(crate::manifests::icon_problems(stem, bytes));
    out.extend(test_double_problems(bytes));
    out
}

/// Names that only the test doubles define: the C exports of the fake Ryzen Master SDK and the RTTI
/// name of its classes (present in any image that links them, release builds included).
pub const TEST_DOUBLE_MARKERS: &[&str] = &[
    "perfy_rm_fake",
    ".?AVFakePlatform@@",
    ".?AVFakeCpu@@",
    // R28b-F04: the fault battery (`perfy_collect::fault`, test and dev profiles only) in a shipped executable.
    "injected fault",
];

/// Problems when an executable contains test-double code (SG1-F06: the fake SDK is compiled into its own
/// library and linked by the tests only).
pub fn test_double_problems(bytes: &[u8]) -> Vec<String> {
    TEST_DOUBLE_MARKERS
        .iter()
        .filter(|m| bytes.windows(m.len()).any(|w| w == m.as_bytes()))
        .map(|m| format!("contains test-double code ({m})"))
        .collect()
}

/// The checks of a staged payload file (`cargo xtask stage`, `head` the current commit): [`payload_problems`], and for
/// a `perfy-elevated-tests` binary the record that [`run`] wrote for its SHA-256 at that commit from a clean tree,
/// and the name check of the crate's committed source (`crate::elevnames`, DEC-169). Nothing is run or copied
/// (W2S-F01, W2S-F07): the bytes are parsed and hashed only.
pub fn staged_payload_problems(
    repo: &std::path::Path,
    head: &str,
    file_name: &str,
    bytes: &[u8],
) -> Vec<String> {
    let mut problems = payload_problems(file_name, bytes);
    if payload_stem(file_name).starts_with("perfy_elevated_tests") {
        let record = crate::elevnames::read_record(&crate::elevnames::record_path(repo, file_name));
        let sha = crate::sha256::hex(&crate::sha256::sha256(bytes));
        problems.extend(crate::elevnames::stage_problems(
            &record,
            &sha,
            head,
            &crate::elevnames::committed_problems(repo, head),
        ));
    }
    problems
}

/// The commit at `HEAD`.
fn head_commit(repo: &std::path::Path) -> Result<String, String> {
    let out = crate::gitcmd::git(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| format!("git rev-parse: {e}"))?;
    if !out.status.success() {
        return Err("git rev-parse HEAD failed".to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The commit and tree state of the sources, read before and after the build (DEC-169): `clean` only when both
/// reads give the same commit and unchanged [`crate::elevnames::RECORD_INPUTS`].
fn build_state(repo: &std::path::Path) -> Result<(String, &'static str), String> {
    Ok((head_commit(repo)?, crate::elevnames::tree_state(repo)?))
}

/// Writes the name-check record of a release test binary `file_name` with the SHA-256 `sha` (DEC-169); returns its
/// path and tree state.
fn write_record(
    repo: &std::path::Path,
    file_name: &str,
    sha: &str,
    before: &Result<(String, &'static str), String>,
) -> Result<(std::path::PathBuf, &'static str), String> {
    let after = build_state(repo)?;
    let before = before.as_ref().map_err(String::clone)?;
    let tree = crate::elevnames::record_tree((&before.0, before.1), (&after.0, after.1));
    let text = crate::elevnames::render_record(file_name, sha, &after.0, tree)?;
    let path = crate::elevnames::record_path(repo, file_name);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, tree))
}

pub fn run(list_imports: bool) -> bool {
    let repo = crate::repo_root();
    // DEC-169: the elevated tests' source is checked, and the commit and tree state read, before the build; the
    // test binaries are never run.
    let before = build_state(&repo);
    let elevated_names = crate::elevnames::working_tree_names(&repo);
    // SG6D-F11: the same remapped paths and PDB name as the package's release build (remap.rs).
    let remap = match crate::remap::release_config(&repo) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("hardening: {e}");
            return false;
        }
    };
    let with_remap = |args: &[&'static str]| -> Vec<String> {
        args.iter()
            .map(|a| (*a).to_owned())
            .chain(remap.iter().cloned())
            .collect()
    };
    let shipped_args = with_remap(&[
        "build",
        "--locked",
        "--quiet",
        "--release",
        "--workspace",
        "--exclude",
        "xtask",
        "--bins",
    ]);
    let shipped = match crate::artifacts::build_executables(
        &shipped_args.iter().map(String::as_str).collect::<Vec<_>>(),
    ) {
        Ok(exes) => exes,
        Err(e) => {
            eprintln!("hardening: {e}");
            return false;
        }
    };
    // The elevated test binaries run as an administrator through the staged runner: same rules.
    let elevated_args = with_remap(&[
        "test",
        "--no-run",
        "--locked",
        "--quiet",
        "--release",
        "--package",
        "perfy-elevated-tests",
    ]);
    let elevated = match crate::artifacts::build_executables(
        &elevated_args.iter().map(String::as_str).collect::<Vec<_>>(),
    ) {
        Ok(exes) => exes,
        Err(e) => {
            eprintln!("hardening: {e}");
            return false;
        }
    };
    let mut ok = true;
    for bin in BINARIES {
        if !shipped.iter().any(|p| crate::artifacts::stem(p) == *bin) {
            eprintln!("hardening: cargo did not report an executable for {bin}");
            ok = false;
        }
    }
    if elevated.is_empty() {
        eprintln!("hardening: cargo did not report a perfy-elevated-tests executable");
        ok = false;
    }
    let checked = shipped
        .iter()
        .map(|p| (p, binary_dlls(&crate::artifacts::stem(p)), false))
        .chain(elevated.iter().map(|p| (p, TEST_ALLOWED_DLLS, true)));
    for (path, extra_dlls, elevated_test) in checked {
        let name = crate::artifacts::stem(path);
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("hardening: {name}: {e}");
                ok = false;
                continue;
            }
        };
        if list_imports && let Ok(dlls) = Pe::parse(&bytes).and_then(|pe| pe.imported_dlls()) {
            println!("hardening: {name} imports {}", dlls.join(", "));
        }
        let mut problems = exe_problems(&name, &bytes, extra_dlls);
        // DEC-169: a release test binary is recorded only when the source it was built from passed the name check.
        if elevated_test && let Err(names) = &elevated_names {
            problems.extend(names.iter().map(|p| format!("elevated test names: {p}")));
        }
        let sha = crate::sha256::hex(&crate::sha256::sha256(&bytes));
        if problems.is_empty() && elevated_test {
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match write_record(&repo, &file_name, &sha, &before) {
                Ok((record, tree)) => {
                    println!(
                        "hardening: {name} ok, sha256 {sha}, name-check record {} (tree {tree})",
                        record.display()
                    );
                    // N118-SR-05: the binary's own checks passed, so the command still succeeds, but a record of a
                    // modified tree is one that `cargo xtask stage` refuses: say so now, not at stage time.
                    if tree != "clean" {
                        eprintln!(
                            "hardening: warning: {name} was built from modified sources or across a commit; \
                             `cargo xtask stage` refuses its record: commit, then run hardening again"
                        );
                    }
                }
                Err(e) => problems.push(format!("cannot write its name-check record: {e}")),
            }
        } else if problems.is_empty() {
            println!("hardening: {name} ok, sha256 {sha}");
        }
        if !problems.is_empty() {
            eprintln!("hardening: {name}: {}", problems.join("; "));
            ok = false;
        }
    }
    ok
}

/// `cargo xtask hardening --rmsdk-probe` (M0b5C-F02, #148): the staged `rm_probe.exe` is the release build with
/// feature `rmsdk`, which [`run`] does not build. Builds it alone in a fresh folder
/// (`target\hardening\cargo-rmsdk-probe`) with the package's remapped paths and the SDK headers of
/// `PERFY_RMSDK_DIR`, checks it as the package checks its rmsdk broker (image flags, imports within
/// `rm_probe`'s allow-list, manifest, icon, no test-double code, the shim present) and prints its path and
/// SHA-256, the value `cargo xtask stage --payload` takes.
pub fn rmsdk_probe() -> bool {
    match rmsdk_probe_build() {
        Ok((exe, hash)) => {
            println!(
                "hardening: rm_probe.exe (feature rmsdk) ok: {} sha256 {hash}",
                exe.display()
            );
            true
        }
        Err(e) => {
            eprintln!("hardening: {e}");
            false
        }
    }
}

fn rmsdk_probe_build() -> Result<(std::path::PathBuf, String), String> {
    let repo = crate::repo_root();
    let sdk = crate::msi::rmsdk_input(std::env::var_os(crate::msi::RMSDK_ENV))?;
    let target = repo
        .join("target")
        .join("hardening")
        .join("cargo-rmsdk-probe");
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    let remap = crate::remap::release_config(&repo)?;
    let status = std::process::Command::new(env!("CARGO"))
        .current_dir(&repo)
        .args([
            "build",
            "--release",
            "--locked",
            "--offline",
            "--quiet",
            "--target-dir",
        ])
        .arg(&target)
        .args(&remap)
        .args([
            "--package",
            "perfy-broker",
            "--features",
            "rmsdk",
            "--bin",
            "rm_probe",
        ])
        .env(crate::msi::RMSDK_ENV, &sdk)
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("the release build of rm_probe with feature rmsdk failed".into());
    }
    let exe = target
        .join(crate::inventory::TARGET)
        .join("release")
        .join("rm_probe.exe");
    let bytes = std::fs::read(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let mut problems = exe_problems("rm_probe", &bytes, binary_dlls("rm_probe"));
    problems.extend(crate::msi::rmsdk_build_problems(&bytes));
    if !problems.is_empty() {
        return Err(format!("rm_probe.exe: {}", problems.join("; ")));
    }
    let hash = crate::sha256::hex(&crate::sha256::sha256(&bytes));
    Ok((exe, hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn network_dlls_are_rejected_in_any_case() {
        let found = import_problems(&names(&["KERNEL32.dll", "WS2_32.dll"]), &[]);
        assert_eq!(found, ["imports forbidden ws2_32.dll"]);
    }

    #[test]
    fn unknown_dlls_are_rejected() {
        let found = import_problems(&names(&["user32.dll"]), &[]);
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[test]
    fn std_and_crt_imports_are_accepted() {
        let ok = names(&[
            "KERNEL32.dll",
            "ntdll.dll",
            "bcryptprimitives.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
            "api-ms-win-core-synch-l1-2-0.dll",
        ]);
        assert!(import_problems(&ok, &[]).is_empty());
    }

    #[test]
    fn source_dlls_are_allowed_only_for_the_binaries_that_read_sources() {
        let dlls = names(&["KERNEL32.dll", "pdh.dll", "wlanapi.dll"]);
        assert!(import_problems(&dlls, binary_dlls("perfy-probe")).is_empty());
        assert!(import_problems(&dlls, binary_dlls("perfy-collector")).is_empty());
        assert_eq!(import_problems(&dlls, binary_dlls("perfy-broker")).len(), 2);
        assert_eq!(import_problems(&dlls, binary_dlls("perfy-agent")).len(), 2);
        assert!(
            BINARY_DLLS
                .iter()
                .flat_map(|(_, d)| d.iter())
                .all(|d| !FORBIDDEN_DLLS.contains(d)),
            "no network DLL may be allowed per binary"
        );
    }

    /// DEC-248 (item 431): the event log API is imported by the collector (the System log, G-01) and by the UI (the
    /// broker's chip IDs event in the hardware report), and by no other executable.
    #[test]
    fn the_event_log_api_is_allowed_for_the_collector_and_the_ui_only() {
        let dlls = names(&["KERNEL32.dll", "wevtapi.dll"]);
        assert!(import_problems(&dlls, binary_dlls("perfy-collector")).is_empty());
        assert!(import_problems(&dlls, binary_dlls("perfy")).is_empty());
        for other in ["perfy-broker", "perfy-agent", "perfy-probe", "rm_probe"] {
            assert_eq!(
                import_problems(&dlls, binary_dlls(other)).len(),
                1,
                "{other}"
            );
        }
    }

    #[test]
    fn the_agent_may_import_its_window_and_token_dlls_but_not_the_shell() {
        let ok = names(&[
            "KERNEL32.dll",
            "USER32.dll",
            "ADVAPI32.dll",
            "WINTRUST.dll",
            "CRYPT32.dll",
        ]);
        assert!(import_problems(&ok, binary_dlls("perfy-agent")).is_empty());
        let shell = names(&["shell32.dll", "ole32.dll", "propsys.dll", "gdi32.dll"]);
        assert_eq!(import_problems(&shell, binary_dlls("perfy-agent")).len(), 4);
    }

    /// DEC-186: the VC runtime is linked into every executable, so an import of it means a build that lost
    /// `+crt-static`, and a machine without the redistributable would refuse to start it.
    #[test]
    fn no_executable_may_import_the_vc_runtime() {
        let dlls = names(&["VCRUNTIME140.dll", "VCRUNTIME140_1.dll", "MSVCP140.dll"]);
        for bin in [
            "perfy",
            "perfy-collector",
            "perfy-broker",
            "perfy-agent",
            "perfy-probe",
            "rm_probe",
        ] {
            assert_eq!(import_problems(&dlls, binary_dlls(bin)).len(), 3, "{bin}");
        }
    }

    /// SG3B-F12: `rm_probe` resolves the COM functions at run time (`perfy_win::comsec`), so it may not import
    /// `ole32.dll` (which would load user32, gdi32 and win32u into the probe and its helpers).
    #[test]
    fn rm_probe_may_not_import_ole32() {
        assert!(!binary_dlls("rm_probe").contains(&"ole32.dll"));
    }

    /// BC-76: a Win32k disable fails with error 19 once `user32.dll` is in the process (measured 2026-10-04 with
    /// `ole32.dll` loaded); the broker may import no DLL that is or loads one of them, so that it keeps a small
    /// import surface and the option of the Win32k disable (dropped from `BROKER_MITIGATIONS` by SG3B-F02).
    #[test]
    fn the_broker_may_import_no_dll_that_loads_win32k_clients() {
        for dll in [
            "user32.dll",
            "gdi32.dll",
            "win32u.dll",
            "ole32.dll",
            "oleaut32.dll",
            "shell32.dll",
            "combase.dll",
        ] {
            assert_eq!(
                import_problems(&names(&[dll]), binary_dlls("perfy-broker")).len(),
                1,
                "{dll}"
            );
        }
    }

    #[test]
    fn userenv_is_allowed_only_for_the_elevated_test_executables() {
        let dlls = names(&["KERNEL32.dll", "USERENV.dll"]);
        assert_eq!(import_problems(&dlls, &[]).len(), 1);
        assert!(import_problems(&dlls, TEST_ALLOWED_DLLS).is_empty());
    }

    /// Regression (SG1-F03): a staged payload is checked with the DLL list of its own binary, so the probe
    /// with its source DLLs can be staged and a broker with the same imports cannot.
    #[test]
    fn payload_dll_lists_follow_the_binary_name() {
        let probe = names(&["KERNEL32.dll", "pdh.dll", "wlanapi.dll", "advapi32.dll"]);
        assert!(import_problems(&probe, payload_extra_dlls("perfy-probe.exe")).is_empty());
        assert!(import_problems(&probe, payload_extra_dlls("PERFY-PROBE.EXE")).is_empty());
        assert_eq!(
            import_problems(&probe, payload_extra_dlls("perfy-broker.exe")).len(),
            2,
            "pdh.dll and wlanapi.dll"
        );
        assert_eq!(
            payload_extra_dlls("perfy_elevated_tests-0123abcd.exe"),
            TEST_ALLOWED_DLLS
        );
        assert!(payload_extra_dlls("other.exe").is_empty());
        assert_eq!(payload_stem("perfy-probe.exe"), "perfy-probe");
        assert_eq!(payload_stem("x.EXE"), "x");
        assert_eq!(payload_stem(".exe"), ".exe");
    }

    /// Regression (SG1-F03): the manifest check runs on staged payloads: an image without the shipped
    /// manifest is refused under a shipped name.
    #[test]
    fn payload_manifest_is_checked_for_shipped_names() {
        let exe = std::fs::read(std::env::current_exe().expect("exe path")).expect("read exe");
        let as_probe = payload_problems("Perfy-Probe.EXE", &exe);
        assert!(
            as_probe
                .iter()
                .any(|p| p.contains("manifest") || p.contains("missing {8e0f")),
            "{as_probe:?}"
        );
        let as_other = payload_problems("other.exe", &exe);
        assert!(
            !as_other
                .iter()
                .any(|p| p.contains("manifest") || p.starts_with("missing {")),
            "{as_other:?}"
        );
    }

    /// Regression (SG1-F06): an image that links the fake Ryzen Master SDK is refused.
    #[test]
    fn test_double_code_is_refused() {
        let mut image = vec![0u8; 64];
        image.extend_from_slice(b"..perfy_rm_fake_set_mode..");
        assert_eq!(test_double_problems(&image).len(), 1);
        image.extend_from_slice(b".?AVFakePlatform@@");
        assert_eq!(test_double_problems(&image).len(), 2);
        assert!(test_double_problems(b"perfy_rm_init perfy_rm_read_cpu").is_empty());
    }

    /// R9-F06: `perfy_win::rstmgr` (Restart Manager, used by perfy-agent's integration test) is compiled into every
    /// consumer of perfy-win and dropped at link time. No shipped binary may import rstrtmgr.dll, so a call from
    /// shipped code fails `cargo xtask hardening`; this test refuses the DLL on any allow-list.
    #[test]
    fn no_binary_may_import_the_restart_manager() {
        let dlls = names(&["rstrtmgr.dll", "RstrtMgr.DLL"]);
        for (bin, extra) in BINARIES
            .iter()
            .map(|b| (*b, binary_dlls(b)))
            .chain(BINARY_DLLS.iter().copied())
            .chain([("perfy-elevated-tests", TEST_ALLOWED_DLLS)])
        {
            assert_eq!(import_problems(&dlls, extra).len(), 2, "{bin}");
        }
    }

    #[test]
    fn this_test_binary_passes_the_image_flags() {
        let exe = std::fs::read(std::env::current_exe().expect("exe path")).expect("read exe");
        let problems: Vec<_> = image_problems(&exe, &[])
            .into_iter()
            .filter(|p| !p.starts_with("imports"))
            .collect();
        assert!(problems.is_empty(), "{problems:?}");
    }

    /// DEC-169 (BC-2800; W2PR-F02, W2S-F01, W2S-F07 regression test): a staged `perfy_elevated_tests-*` payload is
    /// accepted only with the record of its hardening build, and the stage-time check runs nothing: given the bytes of
    /// a test executable (this one) without a record, it names the missing record; before DEC-169 it wrote the bytes
    /// under `target\name-check`, ran them and reported a failed own name check. A payload of another name gets no
    /// name-check problem.
    #[test]
    fn a_staged_elevated_test_binary_needs_the_record_of_its_build() {
        let exe = std::fs::read(std::env::current_exe().expect("exe path")).expect("read exe");
        let repo = crate::repo_root();
        let head = head_commit(&repo).expect("HEAD");
        let staged = staged_payload_problems(
            &repo,
            &head,
            "perfy_elevated_tests-118000000000000a.exe",
            &exe,
        );
        assert!(
            staged.iter().any(|p| p.starts_with("no name-check record"))
                && !staged.iter().any(|p| p.contains("did not pass once")),
            "{staged:?}"
        );
        let other = staged_payload_problems(&repo, &head, "other.exe", &exe);
        assert!(!other.iter().any(|p| p.contains("name-check")), "{other:?}");
    }
}
