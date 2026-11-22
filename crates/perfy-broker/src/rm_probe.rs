//! `rm_probe`: the M0b.5 Ryzen Master capability probe (docs/design/sensors.md section 13 item 3,
//! docs/design/security-architecture.md sections 4 and 8.1). Run once, as SYSTEM, from a staged one-shot
//! task; it follows the helper sequence of the design so that M0b.5 measures what the M4b helper will do.
//!
//! Every mode, the helpers' included, first turns the loader's error dialogs off (item 414): a DLL that cannot load
//! returns its error (193 for a file that is not a PE image) instead of a dialog that waits for a click.
//!
//! Coordinator (no vendor code in this process):
//! 1. `SetDefaultDllDirectories(System32)`; every privilege but SeChangeNotifyPrivilege removed (and the
//!    extra privileges of the listed variants, which their helpers keep: `base-priority` and `relaxed` keep
//!    SeIncreaseBasePriorityPrivilege, [`coordinator_privileges`], M0b5B-F06); token dump.
//! 2. Driver pre-flight: the pinned SDK driver service exists, is RUNNING, and its image (admin-only
//!    file and folders, one link) has the pinned SHA-256; otherwise `DriverNotRunning`, exit 4, and the
//!    SDK is never loaded.
//! 3. Snapshot of the driver and Win32 services (state, image path, start type), of the driver's
//!    configuration, and of the service keys in the registry (`perfy_win::svcreg`: every key under
//!    `HKLM\SYSTEM\CurrentControlSet\Services` with its last-write time and raw `ImagePath`, `Start`,
//!    `Type` and `ObjectName`, SG1S-F03), since a direct registry write is not visible to the SCM before
//!    the next boot.
//! 4. The helpers (`rm_probe --helper`, this executable), one per variant of `--variants` in order
//!    (default `enabled-set,strict`, the batch-1 set; [`VARIANTS`]), each in a job (kill on close, one
//!    process, 256 MiB, die on unhandled exception, CPU cap) with the variant's mitigations at creation,
//!    the restricted child-process policy, a System32-only PATH and the executable's folder as working
//!    folder. A diagnostic variant runs the idle phase, then a load of `--threads` busy threads generated
//!    here; the first diagnostic variant whose helper succeeds ends the diagnostic list (the later ones are
//!    recorded as skipped). Compatibility variants (`strict`, `dyncode`) run 5 s, always, and never decide
//!    the outcome. `\Energy Meter(*)\Power` is logged at 1 Hz meanwhile (invariant CSV).
//! 5. A snapshot after each helper (SG1A-F03): a new service, the pinned driver's disappearance, a changed
//!    image path or start type of any service or driver, a type change with a driver bit before or after, a
//!    driver state change or a change of the pinned driver's configuration is an unexpected side effect,
//!    and so is any difference of the registry snapshot but a foreign key's disappearance (a new service
//!    key, the pinned driver's key vanishing, a changed value, the `Type` included, a changed last-write
//!    time, a key that became readable or unreadable, a failed snapshot; SG1S-F03): the remaining variants
//!    are skipped, `Disabled{UnexpectedSideEffect}`, exit 5. State changes of Win32 services are recorded
//!    (`service_state_changes`), not side effects; a foreign service or key that vanished (BC-2512) and an
//!    SCM type change between two Win32-only types (DEC-165) are not side effects either, and are not
//!    recorded in the result.
//!
//! Helper: privileges removed (but the variant's extra ones), COM security preset before any vendor DLL
//! (unless the variant omits it), `Device.dll` then `Platform.dll` through the verified loader (pinned SHA-256, version and signer; module audit), the
//! shim initialised with `GetPlatform`, the CPU's identity getters once, `GetCPUParameters` at 1 Hz (the
//! first three with the shim's read diagnostics), each call while `Global\Access_PCI` is held (DEC-107 D3 B;
//! #148), then shut down. The module audit
//! (System32 itself, WinSxS, the executable's folder and the two verified files only) runs again after
//! the initialisation and after the last call, and the module lists go into the helper result
//! (SG1A-F04); a foreign module fails the helper.
//!
//! Pin check (`rm_probe --check-pins`, same pins, SG1A-F02 and SG1A-F09): non-elevated, before staging.
//! It runs the driver pre-flight and, for `Device.dll` and `Platform.dll`, every check of the verified
//! loader on the held handles (path, links, admin-only file and folders, SHA-256, version, signer)
//! without loading anything, prints one line per item and exits 0 when every pin holds, 6 otherwise.
//!
//! Every pin comes from the command line (the staged step, audited and committed); the SDK folder (the
//! SDK's `bin` folder, which holds the DLLs) never comes from an environment variable. Results are written as new files (no link followed) into
//! `--out-dir`, which the staged step creates with a protected descriptor. Without feature `rmsdk` the
//! helper reports `BuiltWithoutFeature`.

#![allow(dead_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod rmsdk;
mod wksta_diag;

use std::ffi::CStr;
use std::fmt::Write as _;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const EXIT_USAGE: u8 = 2;
const EXIT_BUILT_WITHOUT_FEATURE: u8 = 3;
const EXIT_DRIVER_NOT_RUNNING: u8 = 4;
const EXIT_SIDE_EFFECT: u8 = 5;
const EXIT_HELPER_FAILED: u8 = 6;
const EXIT_FAILED: u8 = 1;

/// Pinned values of one run, all from the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    pub sdk_dir: String,
    pub driver_service: String,
    pub driver_sha256: [u8; 32],
    pub device_sha256: [u8; 32],
    pub device_version: [u16; 4],
    pub platform_sha256: [u8; 32],
    pub platform_version: [u16; 4],
    pub signer: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Args {
    pub helper: bool,
    pub check_pins: bool,
    pub out: String,
    pub pins: Pins,
    pub idle_s: u32,
    pub load_s: u32,
    pub threads: u32,
    /// Coordinator: the variants to run, in order.
    pub variants: Vec<&'static Variant>,
    /// Helper: the variant it runs.
    pub variant: &'static Variant,
}

/// The mitigation set a helper variant is created with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mitigations {
    /// The enabled set of the design (`perfy_win::helper::mitigation_policy` without optional ones).
    EnabledSet,
    /// The enabled set plus PROHIBIT_DYNAMIC_CODE (compatibility check).
    DynamicCodeProhibited,
    /// The enabled set plus PROHIBIT_DYNAMIC_CODE and Win32k disable (the batch-1 `strict` run).
    Strict,
    /// No mitigation forced at creation (the image's defaults): the control variant.
    ProcessDefault,
}

impl Mitigations {
    pub fn name(self) -> &'static str {
        match self {
            Self::EnabledSet => "enabled-set",
            Self::DynamicCodeProhibited => "enabled-set+prohibit-dynamic-code",
            Self::Strict => "enabled-set+prohibit-dynamic-code+win32k-disable",
            Self::ProcessDefault => "process-default",
        }
    }

    /// The two mitigation policy words given to `perfy_win::helper::spawn`.
    pub fn policy(self) -> [u64; 2] {
        use perfy_win::helper::{Optional, mitigation_policy};
        match self {
            Self::EnabledSet => mitigation_policy(Optional::default()),
            Self::DynamicCodeProhibited => mitigation_policy(Optional {
                prohibit_dynamic_code: true,
                win32k_disable: false,
            }),
            Self::Strict => mitigation_policy(Optional {
                prohibit_dynamic_code: true,
                win32k_disable: true,
            }),
            Self::ProcessDefault => [0, 0],
        }
    }
}

/// A helper variant (M0b.5b): what it relaxes from the batch-1 `enabled-set` helper. Every variant runs
/// as SYSTEM in a job (kill on close, one active process, 256 MiB) with the restricted child-process
/// policy, the verified loader, the module audit and the side-effect snapshots.
#[derive(Debug, PartialEq, Eq)]
pub struct Variant {
    pub name: &'static str,
    /// A compatibility variant: always runs (5 s), never ends the list and never decides the outcome.
    pub compat: bool,
    /// The COM security preset before any vendor DLL; without it the SDK's own `CoInitializeSecurity`
    /// applies.
    pub com_preset: bool,
    /// Privileges kept (and enabled) besides SeChangeNotifyPrivilege.
    pub extra_privileges: &'static [&'static str],
    pub mitigations: Mitigations,
    /// Hard CPU-rate cap of the job, percent of the machine (100: no effective cap).
    pub cpu_percent: u32,
    /// The standard machine variables of a SYSTEM process ([`SYSTEM_VARIABLES`]) besides SystemRoot and
    /// PATH.
    pub system_environment: bool,
    /// The SDK's on-demand System32 modules loaded before the SDK (M0b.5c, BC-64:
    /// `perfy_win::oscheck::SDK_ON_DEMAND_MODULES`), after the DLL-search restriction of `main()`.
    pub preload: bool,
}

/// The only privilege whose absence changes an SDK call on the `bUseCPUOnly` path (static analysis,
/// 2026-10-04): `SetPriorityClass(REALTIME_PRIORITY_CLASS)` in the PCI scan is silently lowered to HIGH
/// without it (the SDK ignores the result). The SDK names no privilege and calls no privilege API.
pub const BASE_PRIORITY: &str = "SeIncreaseBasePriorityPrivilege";

/// The machine variables a SYSTEM process normally has, passed by the `relaxed` variant (values from
/// this process's own environment, the SYSTEM task's).
pub const SYSTEM_VARIABLES: [&str; 13] = [
    "SystemDrive",
    "windir",
    "ProgramData",
    "ALLUSERSPROFILE",
    "ProgramFiles",
    "CommonProgramFiles",
    "TEMP",
    "TMP",
    "ComSpec",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "PATHEXT",
];

/// Every helper variant (docs/design/security-architecture.md section 8.1).
pub const VARIANTS: [Variant; 7] = [
    // V1, batch-1 helper: the M4b design.
    Variant {
        name: "enabled-set",
        compat: false,
        com_preset: true,
        extra_privileges: &[],
        mitigations: Mitigations::EnabledSet,
        cpu_percent: 25,
        system_environment: false,
        preload: false,
    },
    // Batch-1 compatibility run (dies at DLL initialisation: rm_probe imports ole32, which imports user32).
    Variant {
        name: "strict",
        compat: true,
        com_preset: true,
        extra_privileges: &[],
        mitigations: Mitigations::Strict,
        cpu_percent: 25,
        system_environment: false,
        preload: false,
    },
    // V2: V1 without the COM security preset.
    Variant {
        name: "no-com-preset",
        compat: false,
        com_preset: false,
        extra_privileges: &[],
        mitigations: Mitigations::EnabledSet,
        cpu_percent: 25,
        system_environment: false,
        preload: false,
    },
    // V3: V1 keeping SeIncreaseBasePriorityPrivilege.
    Variant {
        name: "base-priority",
        compat: false,
        com_preset: true,
        extra_privileges: &[BASE_PRIORITY],
        mitigations: Mitigations::EnabledSet,
        cpu_percent: 25,
        system_environment: false,
        preload: false,
    },
    // V4, control: every relaxation that keeps SYSTEM, the job and no child process.
    Variant {
        name: "relaxed",
        compat: false,
        com_preset: false,
        extra_privileges: &[BASE_PRIORITY],
        mitigations: Mitigations::ProcessDefault,
        cpu_percent: 100,
        system_environment: true,
        preload: false,
    },
    // Compatibility: V1 plus PROHIBIT_DYNAMIC_CODE alone (never tested on its own in batch 1).
    Variant {
        name: "dyncode",
        compat: true,
        com_preset: true,
        extra_privileges: &[],
        mitigations: Mitigations::DynamicCodeProhibited,
        cpu_percent: 25,
        system_environment: false,
        preload: false,
    },
    // V5 (M0b.5c): V1 with the SDK's on-demand System32 modules preloaded (BC-64), the M4b fix candidate.
    Variant {
        name: "preload",
        compat: false,
        com_preset: true,
        extra_privileges: &[],
        mitigations: Mitigations::EnabledSet,
        cpu_percent: 25,
        system_environment: false,
        preload: true,
    },
];

/// The batch-1 variant list, the default.
pub const DEFAULT_VARIANTS: &str = "enabled-set,strict";

/// The variant named `name`.
pub fn variant(name: &str) -> Option<&'static Variant> {
    VARIANTS.iter().find(|v| v.name == name)
}

/// Parses `--variants`: known names, comma-separated, no duplicate, at least one diagnostic variant.
pub fn parse_variants(text: &str) -> Result<Vec<&'static Variant>, String> {
    let mut out: Vec<&'static Variant> = Vec::new();
    for name in text.split(',') {
        let v = variant(name).ok_or(format!("unknown variant {name:?}"))?;
        if out.iter().any(|o| o.name == v.name) {
            return Err(format!("variant {name} is given twice"));
        }
        out.push(v);
    }
    if !out.iter().any(|v| !v.compat) {
        return Err("--variants needs at least one diagnostic variant".to_owned());
    }
    Ok(out)
}

/// The privileges the coordinator keeps: SeChangeNotifyPrivilege and every extra privilege of the
/// listed variants (a helper inherits the coordinator's token and removes what its variant does not
/// keep).
pub fn coordinator_privileges(variants: &[&Variant]) -> Vec<&'static str> {
    let mut keep = vec![perfy_win::privilege::KEPT];
    for v in variants {
        for p in v.extra_privileges {
            if !keep.contains(p) {
                keep.push(p);
            }
        }
    }
    keep
}

/// The helper's environment: SystemRoot and a System32-only PATH, plus [`SYSTEM_VARIABLES`] (those
/// `lookup` knows) for a variant with `system_environment`.
pub fn helper_environment(
    v: &Variant,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let root = lookup("SystemRoot").ok_or("SystemRoot is not set")?;
    let mut env = vec![
        ("SystemRoot".to_owned(), root.clone()),
        ("PATH".to_owned(), format!("{root}\\System32;{root}")),
    ];
    if v.system_environment {
        for name in SYSTEM_VARIABLES {
            if let Some(value) = lookup(name) {
                env.push((name.to_owned(), value));
            }
        }
    }
    Ok(env)
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn version(text: &str) -> Option<[u16; 4]> {
    let parts: Vec<u16> = text
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// True when the last component of `path` is `bin` (ASCII case-insensitive): the SDK DLLs are in the
/// SDK's `bin` folder, not in the SDK folder itself (SG1A-F02).
fn is_bin_folder(path: &str) -> bool {
    path.rsplit('\\')
        .next()
        .is_some_and(|leaf| leaf.eq_ignore_ascii_case("bin"))
}

/// A plain absolute drive path without `.`/`..` components or characters Win32 reinterprets, on a drive
/// that is not a network drive (BC-74; checked last, so only a syntactically plain path reaches
/// `GetDriveTypeW`).
fn plain_path(text: &str) -> bool {
    plain_syntax(text) && perfy_win::netpath::check(text).is_ok()
}

fn plain_syntax(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2] == b'\\'
        && !text.ends_with('\\')
        && text[3..]
            .split('\\')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.ends_with([' ', '.']))
        && !text[2..]
            .chars()
            .any(|c| c < ' ' || matches!(c, '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

const USAGE: &str = "\
rm_probe: M0b.5 Ryzen Master capability probe (run as SYSTEM from a staged task)

usage: rm_probe --out-dir <dir> --sdk-dir <dir> --driver-service <name> --driver-sha256 <hex>
                --device-sha256 <hex> --device-version <a.b.c.d> --platform-sha256 <hex>
                --platform-version <a.b.c.d> --signer <name> [--idle-s <n>] [--load-s <n>] [--threads <n>]
                [--variants <name,...>]
       rm_probe --helper --out <file> (same pins) [--seconds <n>] [--variant <name>]
       rm_probe --check-pins (same pins; --out-dir and the durations are accepted and ignored)
       rm_probe --wksta-diag <out.json> --configs <id,...> [--sweep]
       rm_probe --wksta-helper <id> --out <file.json>

--sdk-dir is the SDK's bin folder (the folder that holds Device.dll and Platform.dll).
--check-pins verifies every pin against the files without loading them; exit 0 when all hold, 6 otherwise.
--variants: enabled-set, strict, no-com-preset, base-priority, relaxed, dyncode, preload (default enabled-set,strict).
--wksta-diag (M0b.5c): NetWkstaGetInfo levels 100 and 102 in one helper per configuration (C0-C5, C7, C8)
and, with --sweep, one per privilege of the coordinator's token; no SDK code. Exit 0 once the result is written.
";

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut map: Vec<(&str, &str)> = Vec::new();
    let mut helper = false;
    let mut check_pins = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--helper" => helper = true,
            "--check-pins" => check_pins = true,
            key if key.starts_with("--") => {
                let v = it.next().ok_or(format!("{key} needs a value"))?;
                if map.iter().any(|(k, _)| *k == key) {
                    return Err(format!("{key} is given twice"));
                }
                map.push((key, v.as_str()));
            }
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    if helper && check_pins {
        return Err("--helper and --check-pins exclude each other".to_owned());
    }
    let get = |k: &str| map.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
    let need = |k: &str| get(k).ok_or(format!("{k} is required"));
    let known = [
        "--out-dir",
        "--out",
        "--sdk-dir",
        "--driver-service",
        "--driver-sha256",
        "--device-sha256",
        "--device-version",
        "--platform-sha256",
        "--platform-version",
        "--signer",
        "--idle-s",
        "--load-s",
        "--threads",
        "--seconds",
        "--variants",
        "--variant",
    ];
    if let Some((k, _)) = map.iter().find(|(k, _)| !known.contains(k)) {
        return Err(format!("unknown option {k}"));
    }
    let sha = |k: &str| need(k).and_then(|v| hex32(v).ok_or(format!("{k} needs 64 hex digits")));
    let ver = |k: &str| need(k).and_then(|v| version(v).ok_or(format!("{k} needs a.b.c.d")));
    let number = |k: &str, default: u32, max: u32| -> Result<u32, String> {
        get(k).map_or(Ok(default), |v| {
            v.parse::<u32>()
                .ok()
                .filter(|n| *n <= max)
                .ok_or(format!("{k} accepts 0 to {max}"))
        })
    };
    let sdk_dir = need("--sdk-dir")?.to_owned();
    if !plain_path(&sdk_dir) {
        return Err("--sdk-dir must be a plain absolute path".to_owned());
    }
    if !is_bin_folder(&sdk_dir) {
        return Err("--sdk-dir must name the SDK's bin folder (ending in \\bin)".to_owned());
    }
    let driver_service = need("--driver-service")?.to_owned();
    if driver_service.is_empty()
        || driver_service.len() > 128
        || !driver_service
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("--driver-service accepts [A-Za-z0-9_-], at most 128 characters".to_owned());
    }
    let signer = need("--signer")?.to_owned();
    if signer.is_empty() || signer.len() > 256 || signer.chars().any(char::is_control) {
        return Err("--signer accepts 1 to 256 printable characters".to_owned());
    }
    if helper && get("--variants").is_some() {
        return Err("--variants is a coordinator option".to_owned());
    }
    if !helper && get("--variant").is_some() {
        return Err("--variant is a helper option".to_owned());
    }
    let variants = parse_variants(get("--variants").unwrap_or(DEFAULT_VARIANTS))?;
    let name = get("--variant").unwrap_or("enabled-set");
    let variant = variant(name).ok_or(format!("unknown variant {name:?}"))?;
    let out = if helper {
        need("--out")?.to_owned()
    } else if check_pins {
        get("--out-dir").unwrap_or_default().to_owned()
    } else {
        need("--out-dir")?.to_owned()
    };
    if !(check_pins && out.is_empty()) && !plain_path(&out) {
        return Err("the output path must be a plain absolute path".to_owned());
    }
    let (idle_s, load_s) = if helper {
        (number("--seconds", 10, 600)?, 0)
    } else {
        (number("--idle-s", 60, 600)?, number("--load-s", 60, 600)?)
    };
    Ok(Args {
        helper,
        check_pins,
        out,
        pins: Pins {
            sdk_dir,
            driver_service,
            driver_sha256: sha("--driver-sha256")?,
            device_sha256: sha("--device-sha256")?,
            device_version: ver("--device-version")?,
            platform_sha256: sha("--platform-sha256")?,
            platform_version: ver("--platform-version")?,
            signer,
        },
        idle_s,
        load_s,
        threads: number("--threads", 32, 256)?,
        variants,
        variant,
    })
}

/// Minimal JSON writer (objects of named values, written in order).
#[derive(Default)]
pub struct Json(String);

impl Json {
    fn sep(&mut self) {
        if !self.0.ends_with('{') && !self.0.ends_with('[') && !self.0.is_empty() {
            self.0.push(',');
        }
    }
    pub fn begin(&mut self, key: Option<&str>) {
        self.sep();
        if let Some(k) = key {
            self.key(k);
        }
        self.0.push('{');
    }
    pub fn end(&mut self) {
        self.0.push('}');
    }
    pub fn begin_array(&mut self, key: &str) {
        self.sep();
        self.key(key);
        self.0.push('[');
    }
    pub fn end_array(&mut self) {
        self.0.push(']');
    }
    fn key(&mut self, k: &str) {
        escape(k, &mut self.0);
        self.0.push(':');
    }
    pub fn str(&mut self, key: &str, v: &str) {
        self.sep();
        self.key(key);
        escape(v, &mut self.0);
    }
    pub fn num(&mut self, key: &str, v: f64) {
        self.sep();
        self.key(key);
        number(v, &mut self.0);
    }
    pub fn int(&mut self, key: &str, v: i64) {
        self.sep();
        self.key(key);
        let _ = write!(self.0, "{v}");
    }
    pub fn bool(&mut self, key: &str, v: bool) {
        self.sep();
        self.key(key);
        self.0.push_str(if v { "true" } else { "false" });
    }
    pub fn item_str(&mut self, v: &str) {
        self.sep();
        escape(v, &mut self.0);
    }
    /// `key` with `json`, already valid JSON text, as its value (checked by the caller).
    pub fn raw(&mut self, key: &str, json: &str) {
        self.sep();
        self.key(key);
        self.0.push_str(json);
    }
    pub fn into_string(self) -> String {
        self.0
    }
}

fn escape(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{u:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// A finite number with at most 3 decimals; anything else (or a rounding overflow) is `null`.
fn number(v: f64, out: &mut String) {
    let r = (v * 1000.0).round() / 1000.0;
    if v.is_finite() && r.is_finite() {
        let _ = write!(out, "{r}");
    } else {
        out.push_str("null");
    }
}

/// `\Energy Meter(*)\Power` counts milliwatts (sensors.md §3.3); the CSV column is watts (BC-77: batch 3
/// wrote milliwatts under `rapl_package_w`).
pub fn watts_from_pdh_power(milliwatts: f64) -> f64 {
    milliwatts / 1000.0
}

/// One CSV row in the invariant culture (decimal point, comma separator).
pub fn csv_row(variant: &str, t_s: f64, phase: &str, watts: Option<f64>) -> String {
    let w = watts
        .filter(|w| w.is_finite())
        .map_or(String::new(), |w| format!("{w:.3}"));
    format!("{variant},{t_s:.1},{phase},{w}\n")
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = perfy_win::sha256::Sha256::new();
    h.update(bytes);
    h.finish()
}

/// The driver pre-flight (SG1-12): `Ok(image path)` when the pinned driver service exists, is RUNNING
/// and its admin-only image has the pinned SHA-256; `Err(reason)` (`DriverNotRunning`) otherwise.
pub fn driver_preflight(pins: &Pins) -> Result<String, String> {
    let config = perfy_win::scm::query_service(&pins.driver_service)
        .map_err(|e| format!("cannot query the driver service: {e}"))?
        .ok_or("the driver service does not exist")?;
    if config.state != perfy_win::scm::RUNNING {
        return Err(format!(
            "the driver service is not running (state {})",
            config.state
        ));
    }
    // The Windows folder from the OS, not the inherited SystemRoot variable (BC-74); `HeldFile::open`
    // refuses a network or relative ImagePath before opening it.
    let root = perfy_win::oscheck::system_root()
        .map_err(|e| format!("the Windows folder is not known: {e}"))?;
    let path = perfy_win::scm::driver_path(&config.image_path, &root)
        .ok_or("the driver ImagePath is not a plain path")?;
    let mut held = perfy_win::vendor::HeldFile::open(&path)
        .map_err(|e| format!("the driver image cannot be held: {e}"))?;
    held.check_acl()
        .map_err(|e| format!("the driver image is not admin-only: {e}"))?;
    let bytes = held
        .read_all()
        .map_err(|e| format!("the driver image cannot be read: {e}"))?;
    if sha256(&bytes) != pins.driver_sha256 {
        return Err("the driver image SHA-256 is not the pinned one".to_owned());
    }
    Ok(path)
}

/// The verified-loader allow-list entries of `Device.dll` and `Platform.dll` (paths and pins), in load
/// order.
fn sdk_files(p: &Pins) -> [(String, perfy_win::vendor::Expected<'_>); 2] {
    let entry = |name: &str, sha256: [u8; 32], version: [u16; 4]| {
        (
            format!("{}\\{name}", p.sdk_dir),
            perfy_win::vendor::Expected {
                sha256,
                version: perfy_win::pe::FileVersion(version),
                signature: perfy_win::trust::SignatureKind::Embedded,
                signer: &p.signer,
            },
        )
    };
    [
        entry("Device.dll", p.device_sha256, p.device_version),
        entry("Platform.dll", p.platform_sha256, p.platform_version),
    ]
}

/// The pin check (SG1A-F02): one line per item, and whether every pin holds. Every item is checked
/// even after a failure; nothing is loaded and nothing is written.
pub fn check_pins(p: &Pins) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let mut ok = true;
    match driver_preflight(p) {
        Ok(path) => lines.push(format!(
            "ok      driver {}: RUNNING, image {path} admin-only, SHA-256 pinned",
            p.driver_service
        )),
        Err(reason) => {
            ok = false;
            lines.push(format!("FAILED  driver {}: {reason}", p.driver_service));
        }
    }
    for (path, expected) in &sdk_files(p) {
        match perfy_win::vendor::verify(path, expected) {
            Ok(_held) => lines.push(format!(
                "ok      {path}: one link, admin-only, SHA-256, version and signer pinned"
            )),
            Err(e) => {
                ok = false;
                lines.push(format!("FAILED  {path}: {e}"));
            }
        }
    }
    (lines, ok)
}

fn token_json(j: &mut Json) {
    j.begin(Some("token"));
    match perfy_win::process::token_dump() {
        Ok(t) => {
            j.str(
                "user_is_system",
                if t.user == "S-1-5-18" { "yes" } else { "no" },
            );
            j.begin_array("privileges");
            for (name, _) in &t.privileges {
                j.item_str(name);
            }
            j.end_array();
        }
        Err(e) => j.str("error", &e.to_string()),
    }
    j.end();
}

fn write_new(path: &str, text: &str) -> Result<(), String> {
    perfy_win::outfile::write_new(path, text.as_bytes()).map_err(|e| format!("{path}: {e}"))
}

fn helper_args(args: &Args, out: &str, seconds: u32, v: &Variant) -> Vec<String> {
    let p = &args.pins;
    let hex = |b: &[u8; 32]| perfy_win::sha256::hex(b);
    let ver = |v: &[u16; 4]| format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]);
    let a = vec![
        "--helper".to_owned(),
        "--out".to_owned(),
        out.to_owned(),
        "--sdk-dir".to_owned(),
        p.sdk_dir.clone(),
        "--driver-service".to_owned(),
        p.driver_service.clone(),
        "--driver-sha256".to_owned(),
        hex(&p.driver_sha256),
        "--device-sha256".to_owned(),
        hex(&p.device_sha256),
        "--device-version".to_owned(),
        ver(&p.device_version),
        "--platform-sha256".to_owned(),
        hex(&p.platform_sha256),
        "--platform-version".to_owned(),
        ver(&p.platform_version),
        "--signer".to_owned(),
        p.signer.clone(),
        "--seconds".to_owned(),
        seconds.to_string(),
        "--variant".to_owned(),
        v.name.to_owned(),
    ];
    a
}

/// Runs one helper in its job and logs RAPL power meanwhile; a load of `threads` busy threads starts
/// after `idle_s` seconds and lasts `load_s` seconds. Returns the helper's exit code (None on timeout).
fn run_helper(
    args: &Args,
    v: &Variant,
    idle_s: u32,
    load_s: u32,
    csv: &mut String,
) -> Result<Option<u32>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().ok_or("the executable path is not UTF-8")?;
    let exe = exe.strip_prefix("\\\\?\\").unwrap_or(exe).to_owned();
    let folder = exe
        .rsplit_once('\\')
        .map_or(String::new(), |(d, _)| d.to_owned());
    let label = v.name;
    let out = format!("{}\\helper-{label}.json", args.out);
    let seconds = idle_s.saturating_add(load_s).max(1);
    let hargs = helper_args(args, &out, seconds, v);
    let hrefs: Vec<&str> = hargs.iter().map(String::as_str).collect();
    let env = helper_environment(v, |name| std::env::var(name).ok())?;
    let env_refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let job = perfy_win::helper::Job::new(perfy_win::helper::JobLimits::helper(v.cpu_percent))
        .map_err(|e| e.to_string())?;
    let helper = perfy_win::helper::spawn(
        &exe,
        &hrefs,
        &folder,
        &env_refs,
        &job,
        v.mitigations.policy(),
    )
    .map_err(|e| e.to_string())?;
    // A v2 object only: no Perflib provider DLL in this SYSTEM process (SG1-F15).
    let mut rapl = perfy_win::pdh::Query::open_without_provider_dlls().ok();
    let counter = rapl
        .as_mut()
        .and_then(|q| q.add_english("\\Energy Meter(*)\\Power").ok());
    if let Some(q) = rapl.as_mut() {
        let _ = q.collect();
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut workers = Vec::new();
    let start = Instant::now();
    let deadline = Duration::from_secs(u64::from(seconds) + 60);
    let code = loop {
        match helper.wait(1000) {
            Ok(Some(code)) => break Some(code),
            Ok(None) => {}
            Err(e) => {
                // The coordinator snapshots next: the helper must be gone first (SG3B-F01, BC-31).
                let _ = helper.kill(1);
                let _ = helper.wait(30_000);
                stop.store(true, Ordering::Relaxed);
                return Err(e.to_string());
            }
        }
        let t = start.elapsed().as_secs_f64();
        if load_s > 0 && workers.is_empty() && t >= f64::from(idle_s) {
            for _ in 0..args.threads {
                let stop = Arc::clone(&stop);
                workers.push(std::thread::spawn(move || {
                    let mut x = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        x = std::hint::black_box(
                            x.wrapping_mul(6364136223846793005).wrapping_add(1),
                        );
                    }
                }));
            }
        }
        let phase = if workers.is_empty() { "idle" } else { "load" };
        let watts = match (rapl.as_mut(), counter) {
            (Some(q), Some(c)) => q
                .collect()
                .ok()
                .and_then(|()| q.read_array(c).ok())
                .and_then(|items| {
                    items
                        .into_iter()
                        .find(|s| {
                            s.instance.eq_ignore_ascii_case("RAPL_Package0_PKG") && s.is_valid()
                        })
                        .map(|s| watts_from_pdh_power(s.value))
                }),
            _ => None,
        };
        csv.push_str(&csv_row(label, t, phase, watts));
        if start.elapsed() > deadline {
            // TerminateProcess only starts the termination: wait for it before the coordinator snapshots
            // (SG3B-F01, BC-31).
            let _ = helper.kill(1);
            let _ = helper.wait(30_000);
            break None;
        }
    };
    stop.store(true, Ordering::Relaxed);
    for w in workers {
        let _ = w.join();
    }
    Ok(code)
}

fn coordinator(args: &Args) -> u8 {
    let mut j = Json::default();
    j.begin(None);
    j.str("schema", "perfy-rm-probe/1");
    j.str("probe_version", &perfy_model::build::version_text());
    j.str("shim", rmsdk::SHIM_MARKER);
    // #148 (review M1): the helpers call the SDK only while Global\Access_PCI is held. The broker, which creates
    // it, is stopped during the staged run, so the coordinator creates it (or opens another tool's) with the
    // broker's descriptor, before its privileges go (a Global object needs SeCreateGlobalPrivilege), and keeps it
    // until it ends.
    let pci = perfy_win::busmutex::BusMutex::create(PCI_MUTEX, PCI_MUTEX_SDDL);
    match &pci {
        Ok((_, created)) => j.str("pci_mutex", if *created { "created" } else { "opened" }),
        Err(e) => j.str("pci_mutex", &format!("cannot be created or opened: {e}")),
    }
    let keep = coordinator_privileges(&args.variants);
    let removed = perfy_win::privilege::remove_all_except(&keep);
    j.bool("privileges_removed", removed.is_ok());
    j.begin_array("variants");
    for v in &args.variants {
        j.item_str(v.name);
    }
    j.end_array();
    token_json(&mut j);
    let result_path = format!("{}\\rm-probe.json", args.out);
    let finish = |mut j: Json, status: &str, code: u8| -> u8 {
        j.str("rmsdk", status);
        j.int("exit_code", i64::from(code));
        j.end();
        match write_new(&result_path, &j.into_string()) {
            Ok(()) => code,
            Err(e) => {
                eprintln!("rm_probe: {e}");
                EXIT_FAILED
            }
        }
    };
    if removed.is_err() {
        return finish(j, "Failed{PrivilegeRemoval}", EXIT_FAILED);
    }
    if pci.is_err() {
        return finish(j, "Failed{PciMutex}", EXIT_FAILED);
    }
    j.begin(Some("driver"));
    j.str("service", &args.pins.driver_service);
    let preflight = driver_preflight(&args.pins);
    match &preflight {
        Ok(_) => j.str("status", "Running"),
        Err(reason) => {
            j.str("status", "DriverNotRunning");
            j.str("reason", reason);
        }
    }
    j.end();
    if preflight.is_err() {
        return finish(j, "DriverNotRunning", EXIT_DRIVER_NOT_RUNNING);
    }
    let mut snapshot = perfy_win::scm::list_services();
    let mut registry = perfy_win::svcreg::snapshot();
    j.int(
        "service_keys",
        registry
            .as_ref()
            .map_or(-1, |k| i64::try_from(k.len()).unwrap_or(i64::MAX)),
    );
    let driver_before = perfy_win::scm::query_service(&args.pins.driver_service);
    let mut csv = String::from("variant,t_s,phase,rapl_package_w\n");
    j.begin_array("helpers");
    let mut succeeded: Option<&str> = None;
    let mut effects: Vec<String> = Vec::new();
    let mut state_changes: Vec<String> = Vec::new();
    for v in &args.variants {
        let label = v.name;
        if !effects.is_empty() {
            // A side effect of an earlier helper: the remaining variants are skipped.
            break;
        }
        j.begin(None);
        j.str("label", label);
        variant_json(&mut j, v);
        if !v.compat && succeeded.is_some() {
            j.str("skipped", "an earlier diagnostic variant succeeded");
            j.end();
            continue;
        }
        let (idle, load) = if v.compat {
            (5, 0)
        } else {
            (args.idle_s, args.load_s)
        };
        match run_helper(args, v, idle, load, &mut csv) {
            Ok(Some(code)) => {
                j.int("exit_code", i64::from(code));
                if code == 0 && !v.compat {
                    succeeded = Some(label);
                }
            }
            Ok(None) => j.str("exit_code", "timeout"),
            Err(e) => j.str("error", &e),
        }
        // Snapshots after each helper (SG1A-F03, SG1S-F03), compared with the ones before it.
        let next = perfy_win::scm::list_services();
        let next_registry = perfy_win::svcreg::snapshot();
        let driver_now = perfy_win::scm::query_service(&args.pins.driver_service);
        let mut found = side_effects(
            &snapshot,
            &next,
            &driver_before,
            &driver_now,
            &args.pins.driver_service,
        );
        found.side_effects.extend(registry_side_effects(
            &registry,
            &next_registry,
            &args.pins.driver_service,
        ));
        j.int(
            "side_effects_after",
            i64::try_from(found.side_effects.len()).unwrap_or(i64::MAX),
        );
        effects.extend(
            found
                .side_effects
                .into_iter()
                .map(|e| format!("after {label}: {e}")),
        );
        state_changes.extend(
            found
                .service_state_changes
                .into_iter()
                .map(|e| format!("after {label}: {e}")),
        );
        snapshot = next;
        registry = next_registry;
        j.end();
    }
    j.end_array();
    j.begin_array("side_effects");
    for e in &effects {
        j.item_str(e);
    }
    j.end_array();
    j.begin_array("service_state_changes");
    for e in &state_changes {
        j.item_str(e);
    }
    j.end_array();
    let csv_path = format!("{}\\rapl.csv", args.out);
    if let Err(e) = write_new(&csv_path, &csv) {
        j.str("rapl_csv_error", &e);
    }
    if !effects.is_empty() {
        return finish(j, "Disabled{UnexpectedSideEffect}", EXIT_SIDE_EFFECT);
    }
    match succeeded {
        Some(label) => {
            j.str("succeeded_variant", label);
            finish(j, "Ok", 0)
        }
        None => finish(j, "Failed{Helper}", EXIT_HELPER_FAILED),
    }
}

/// What a variant relaxes, as recorded with its helper.
fn variant_json(j: &mut Json, v: &Variant) {
    j.bool("compat", v.compat);
    j.bool("com_preset", v.com_preset);
    j.begin_array("extra_privileges");
    for p in v.extra_privileges {
        j.item_str(p);
    }
    j.end_array();
    j.str("mitigations", v.mitigations.name());
    j.int("cpu_percent", i64::from(v.cpu_percent));
    j.bool("system_environment", v.system_environment);
    j.bool("preload", v.preload);
}

/// The side effects between two snapshots (SG1A-F03): every disabling difference of the service lists
/// (see `perfy_win::scm::diff`; a foreign service that disappeared is no side effect, BC-2512) and of the
/// pinned driver's configuration; a snapshot that failed is a side effect too (fail closed).
pub fn side_effects(
    before: &perfy_win::Result<Vec<perfy_win::scm::ServiceEntry>>,
    after: &perfy_win::Result<Vec<perfy_win::scm::ServiceEntry>>,
    driver_before: &perfy_win::Result<Option<perfy_win::scm::ServiceConfig>>,
    driver_after: &perfy_win::Result<Option<perfy_win::scm::ServiceConfig>>,
    pinned_driver: &str,
) -> perfy_win::scm::SnapshotDiff {
    let mut out = match (before, after) {
        (Ok(b), Ok(a)) => perfy_win::scm::diff(b, a, pinned_driver),
        _ => perfy_win::scm::SnapshotDiff {
            side_effects: vec!["a service snapshot failed".to_owned()],
            foreign_changes: Vec::new(),
            service_state_changes: Vec::new(),
        },
    };
    match (driver_before, driver_after) {
        (Ok(Some(b)), Ok(Some(a))) => out.side_effects.extend(perfy_win::scm::config_diff(b, a)),
        _ => out
            .side_effects
            .push("the driver configuration could not be read twice".to_owned()),
    }
    out
}

/// The side effects between two registry snapshots of the service keys (SG1S-F03): every disabling
/// difference `perfy_win::svcreg::diff` reports; a snapshot that failed is a side effect too (fail closed).
pub fn registry_side_effects(
    before: &perfy_win::Result<Vec<perfy_win::svcreg::ServiceKey>>,
    after: &perfy_win::Result<Vec<perfy_win::svcreg::ServiceKey>>,
    pinned_driver: &str,
) -> Vec<String> {
    match (before, after) {
        (Ok(b), Ok(a)) => perfy_win::svcreg::diff(b, a, pinned_driver).side_effects,
        _ => vec!["a service registry snapshot failed".to_owned()],
    }
}

/// `GetPlatform` under its plain and its decorated export names.
const GET_PLATFORM: [&CStr; 2] = [c"GetPlatform", c"?GetPlatform@@YAAEAVIPlatform@@XZ"];

fn helper(args: &Args) -> u8 {
    let mut j = Json::default();
    j.begin(None);
    j.str("schema", "perfy-rm-helper/1");
    j.str("label", args.variant.name);
    variant_json(&mut j, args.variant);
    let code = helper_body(args, &mut j);
    j.int("exit_code", i64::from(code));
    j.end();
    match write_new(&args.out, &j.into_string()) {
        Ok(()) => code,
        Err(e) => {
            eprintln!("rm_probe: {e}");
            EXIT_FAILED
        }
    }
}

fn helper_body(args: &Args, j: &mut Json) -> u8 {
    let v = args.variant;
    let mut keep = vec![perfy_win::privilege::KEPT];
    keep.extend_from_slice(v.extra_privileges);
    if let Err(e) = perfy_win::privilege::remove_all_except(&keep) {
        j.str("error", &format!("privileges: {e}"));
        return EXIT_FAILED;
    }
    j.begin_array("privileges_enabled");
    for p in v.extra_privileges {
        j.item_str(&match perfy_win::privilege::enable(p) {
            Ok(()) => format!("{p}: enabled"),
            Err(e) => format!("{p}: {e}"),
        });
    }
    j.end_array();
    token_json(j);
    // COM security before any vendor DLL (SG1-12), unless the variant leaves it to the SDK.
    if v.com_preset {
        match perfy_win::comsec::preset() {
            Ok(()) => j.str("com_security", "preset"),
            Err(e) => {
                j.str("com_security", &e.to_string());
                return EXIT_FAILED;
            }
        }
    } else {
        j.str("com_security", "none before the SDK");
    }
    // M0b.5c (BC-64): after main() restricted the DLL search and before any SDK file is loaded, the modules
    // the SDK reaches only through an on-demand load the restriction refuses, from System32 by full path.
    if v.preload && !preload_json(j) {
        return EXIT_FAILED;
    }
    let [(device, device_pin), (platform, platform_pin)] = sdk_files(&args.pins);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let exe_dir = exe_dir
        .strip_prefix("\\\\?\\")
        .unwrap_or(&exe_dir)
        .to_owned();
    let modules = match perfy_win::vendor::load_all(
        &[(&device, &device_pin), (&platform, &platform_pin)],
        &exe_dir,
    ) {
        Ok(m) => m,
        Err(e) => {
            j.str("load", &e.to_string());
            return EXIT_FAILED;
        }
    };
    j.str("load", "verified");
    let Some(platform_module) = modules.get(1) else {
        return EXIT_FAILED;
    };
    let Some(get_platform) = GET_PLATFORM
        .iter()
        .find_map(|name| platform_module.proc_address(name))
    else {
        j.str("init", "GetPlatform export not found");
        return EXIT_FAILED;
    };
    // M0b.5b: the OS checks of CPlatform::Init, re-run here (netapi32 is loaded by Platform.dll's
    // import), and the handle and thread counts around Init: AccessInit closes the driver, semaphore and
    // mutex handles when it fails, a per-core failure leaves them open.
    os_checks_json(j);
    let before = process_counts();
    // SAFETY: `get_platform` is Platform.dll's GetPlatform export (IPlatform& (void)), from a module
    // verified by the vendor loader and kept loaded in `modules` until the shim is dropped below.
    let (shim, diag) = unsafe { rmsdk::Shim::init_diag(get_platform) };
    let after = process_counts();
    counts_json(j, before, after);
    diag_json(j, "init_diag", &diag);
    if !v.com_preset {
        com_after_init_json(j);
    }
    let verified = [device.as_str(), platform.as_str()];
    let mut shim = match shim {
        Ok(s) => s,
        Err(rmsdk::ShimError::BuiltWithoutFeature) => {
            j.str("init", "BuiltWithoutFeature");
            return EXIT_BUILT_WITHOUT_FEATURE;
        }
        Err(e) => {
            j.str("init", &format!("{e:?}"));
            // The modules the SDK loaded before it failed (recorded only; the helper fails anyway).
            let _ = audit_json(j, "modules_after_init", &exe_dir, &verified);
            return EXIT_FAILED;
        }
    };
    j.str("init", "ok");
    // SG1A-F04: vendor code can load modules itself during initialisation.
    if !audit_json(j, "modules_after_init", &exe_dir, &verified) {
        return EXIT_FAILED;
    }
    // #148: the SDK is called only while Global\Access_PCI is held, as by the broker's helper (DEC-107 D3 B,
    // SG5-F06; the M0b.5 probe predates it). The broker creates the mutex; without it nothing is read.
    let pci = match perfy_win::busmutex::BusMutex::open(PCI_MUTEX) {
        Ok(Some(m)) => m,
        Ok(None) => {
            j.str("pci_mutex", "absent");
            return EXIT_FAILED;
        }
        Err(e) => {
            j.str("pci_mutex", &format!("open failed: {e}"));
            return EXIT_FAILED;
        }
    };
    // #148: the CPU device's read-only identity getters, once: whether the SDK reaches the CPU at all.
    identity_json(j, with_pci(&pci, || shim.cpu_identity()));
    j.begin_array("samples");
    let mut failed = false;
    let mut calls = 0u32;
    // Review L1 (#148): the loop also ends at its run time, so slow failing calls cannot push the helper past
    // the coordinator's deadline (run time + 60 s; a helper killed there loses this record).
    let run = Duration::from_secs(u64::from(args.idle_s.max(1)));
    let started = Instant::now();
    for i in 0..args.idle_s.max(1) {
        if started.elapsed() >= run {
            j.begin(None);
            j.int("t_s", i64::from(i));
            j.str("stopped", "the run time is over");
            j.end();
            break;
        }
        let t0 = Instant::now();
        // #148: the first DIAG_READS reads also record what the SDK reported while GetCPUParameters ran.
        let read = with_pci(&pci, || {
            if i < DIAG_READS {
                let (r, d) = shim.read_cpu_diag();
                (r, Some(d))
            } else {
                (shim.read_cpu(), None)
            }
        });
        match read {
            Err(why) => {
                j.begin(None);
                j.int("t_s", i64::from(i));
                j.str("skipped", &why);
                j.end();
            }
            Ok((Ok(r), d)) => {
                calls += 1;
                sample_json(j, i, &r, d.as_deref());
            }
            Ok((Err(e), d)) => {
                calls += 1;
                j.begin(None);
                j.int("t_s", i64::from(i));
                j.str("error", &format!("{e:?}"));
                if let Some(d) = d.as_deref() {
                    diag_json(j, "read_diag", d);
                }
                j.end();
                failed = true;
                if e.is_fatal() {
                    break;
                }
            }
        }
        // At most one call per second (the SMU is shared).
        std::thread::sleep(Duration::from_secs(1).saturating_sub(t0.elapsed()));
    }
    j.end_array();
    // Review L2 (#148): a run whose every sample was skipped (the PCI mutex held by another tool) read nothing.
    j.int("sdk_calls", i64::from(calls));
    if calls == 0 {
        failed = true;
    }
    if !audit_json(j, "modules_after_last_call", &exe_dir, &verified) {
        failed = true;
    }
    drop(shim);
    drop(modules);
    if failed { EXIT_FAILED } else { 0 }
}

/// Preloads `perfy_win::oscheck::SDK_ON_DEMAND_MODULES` and records `preloaded`: the file names (each
/// checked to be the System32 file; no folder is recorded), or the refusal. Returns whether every module
/// loaded.
fn preload_json(j: &mut Json) -> bool {
    match perfy_win::oscheck::preload_sdk_on_demand_modules() {
        Ok(paths) => {
            j.begin_array("preloaded");
            for p in &paths {
                j.item_str(p.rsplit('\\').next().unwrap_or(""));
            }
            j.end_array();
            true
        }
        Err(e) => {
            j.str("preloaded", &format!("refused: {e}"));
            false
        }
    }
}

/// Records `os_checks`: the workstation product type and `NetWkstaGetInfo(NULL, 100)` (version only), the
/// two checks `CPlatform::Init` makes before it calls into Device.dll.
fn os_checks_json(j: &mut Json) {
    j.begin(Some("os_checks"));
    match perfy_win::oscheck::is_workstation() {
        Ok(w) => j.bool("workstation", w),
        Err(e) => j.str("workstation", &e.to_string()),
    }
    match perfy_win::oscheck::workstation_info() {
        Ok(perfy_win::oscheck::Workstation::Version { major, minor }) => {
            j.int("netwksta_major", i64::from(major));
            j.int("netwksta_minor", i64::from(minor));
        }
        Ok(perfy_win::oscheck::Workstation::Failed(status)) => {
            j.int("netwksta_status", i64::from(status));
        }
        Ok(perfy_win::oscheck::Workstation::NotLoaded) => j.str("netwksta", "netapi32 not loaded"),
        Err(e) => j.str("netwksta", &e.to_string()),
    }
    j.end();
}

/// Without the preset: whether the SDK set the process COM security itself. The preset is attempted
/// now: `RPC_E_TOO_LATE` means something (the SDK's `CoInitializeSecurity`) set it during Init; success
/// means nothing did, and the SYSTEM-only preset applies from here on (fails closed).
fn com_after_init_json(j: &mut Json) {
    j.str(
        "com_security_after_init",
        &match perfy_win::comsec::preset() {
            Ok(()) => "unset by the SDK; preset applied now".to_owned(),
            Err(e)
                if e == perfy_win::Error::hr(
                    "CoInitializeSecurity",
                    perfy_win::comsec::RPC_E_TOO_LATE,
                ) =>
            {
                "set during Init (RPC_E_TOO_LATE)".to_owned()
            }
            Err(e) => e.to_string(),
        },
    );
}

/// This process's handle and thread counts (-1 when unreadable).
fn process_counts() -> (i64, i64) {
    let me = perfy_win::selfproc::current();
    (
        perfy_win::selfproc::handle_count(me).map_or(-1, i64::from),
        perfy_win::selfproc::thread_count().map_or(-1, i64::from),
    )
}

fn counts_json(j: &mut Json, before: (i64, i64), after: (i64, i64)) {
    j.begin(Some("counts_around_init"));
    j.int("handles_before", before.0);
    j.int("handles_after", after.0);
    j.int("threads_before", before.1);
    j.int("threads_after", after.1);
    j.end();
}

/// The bus mutex held around each SDK call (DEC-107 D3 B).
const PCI_MUTEX: &str = r"Global\Access_PCI";
/// The descriptor the broker creates its bus mutexes with (`broker::host::BUS_MUTEX_SDDL`, security-architecture.md
/// §6; a test keeps the two equal): SYSTEM and Administrators may wait and release, nobody else.
const PCI_MUTEX_SDDL: &str = "D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)";
/// Longest wait for [`PCI_MUTEX`] before a sample is skipped.
const PCI_WAIT: Duration = Duration::from_secs(1);
/// The reads that also record the shim's diagnostics (#148).
const DIAG_READS: u32 = 3;

/// Runs `f` while `m` is held (an abandoned mutex counts as held, as in the broker's helper); `Err` with the
/// reason when it could not be taken within [`PCI_WAIT`].
fn with_pci<R>(m: &perfy_win::busmutex::BusMutex, f: impl FnOnce() -> R) -> Result<R, String> {
    use perfy_win::busmutex::Wait;
    match m.wait(PCI_WAIT) {
        Ok(Wait::Acquired(held) | Wait::Abandoned(held)) => {
            let r = f();
            drop(held);
            Ok(r)
        }
        Ok(Wait::TimedOut) => Err(format!("{} held for the whole wait", m.name())),
        Err(e) => Err(format!("{} wait failed: {e}", m.name())),
    }
}

/// The CPU identity getters (#148): each status and, with status 0, its value; or why they were not read.
fn identity_json(j: &mut Json, id: Result<Result<rmsdk::CpuIdentity, rmsdk::ShimError>, String>) {
    j.begin(Some("identity"));
    match id {
        Err(why) => j.str("skipped", &why),
        Ok(Err(e)) => j.str("error", &format!("{e:?}")),
        Ok(Ok(id)) => {
            for (name, status, value) in [
                ("core_count", id.core_count_status, id.core_count),
                ("family", id.family_status, id.family),
                ("model", id.model_status, id.model),
                ("stepping", id.stepping_status, id.stepping),
            ] {
                if status == rmsdk::NOT_CALLED {
                    j.str(&format!("{name}_status"), "not called");
                    continue;
                }
                j.int(&format!("{name}_status"), i64::from(status));
                if status == 0 {
                    j.int(name, i64::from(value));
                }
            }
        }
    }
    j.end();
}

/// The shim's diagnostics under `key` (M0b.5b `init_diag`, #148 `read_diag`): stage, result, Init's value,
/// last error, duration, device type and the first-chance events, each placed in its module by name and
/// offset (no folder is recorded).
fn diag_json(j: &mut Json, key: &str, d: &rmsdk::InitDiag) {
    j.begin(Some(key));
    j.int("diag_version", i64::from(d.diag_version));
    j.str("stage", d.stage_name());
    j.int("result", i64::from(d.result));
    j.int("init_returned", i64::from(d.init_returned));
    j.int("last_error", i64::from(d.last_error));
    j.int("init_ms", i64::from(d.init_ms));
    if d.device_type == rmsdk::NO_DEVICE {
        j.str("device_type", "none");
    } else {
        j.int("device_type", i64::from(d.device_type));
    }
    j.str("seh_code", &format!("0x{:08X}", d.seh_code));
    if d.events_seen == rmsdk::NO_HANDLER {
        j.str("events_seen", "no handler");
    } else {
        j.int("events_seen", i64::from(d.events_seen));
    }
    j.begin_array("events");
    for e in d.events() {
        j.begin(None);
        j.str(
            "kind",
            if e.kind == rmsdk::EVENT_DEBUG_STRING {
                "debug_string"
            } else {
                "exception"
            },
        );
        j.str("code", &format!("0x{:08X}", e.code));
        if e.kind == rmsdk::EVENT_DEBUG_STRING {
            j.str("text", &e.text());
        } else {
            match usize::try_from(e.origin)
                .ok()
                .and_then(perfy_win::dll::module_of)
            {
                Some((module, offset)) => {
                    j.str("module", &module);
                    j.str("offset", &format!("0x{offset:X}"));
                }
                None => j.str("module", "unknown"),
            }
        }
        j.end();
    }
    j.end_array();
    j.end();
}

/// Runs the module audit and records its result under `key`: the module list, or the refusal. Returns
/// whether the audit passed.
fn audit_json(j: &mut Json, key: &str, install_dir: &str, verified: &[&str]) -> bool {
    match perfy_win::vendor::audit_modules(install_dir, verified) {
        Ok(modules) => {
            j.begin_array(key);
            for m in &modules {
                j.item_str(m);
            }
            j.end_array();
            true
        }
        Err(e) => {
            j.str(key, &format!("refused: {e}"));
            false
        }
    }
}

/// One sample: the scalar fields, the names of the fields at -1 (not available), the core count and, for
/// the first reads, the shim's diagnostics (#148).
fn sample_json(j: &mut Json, i: u32, r: &rmsdk::CpuRecord, diag: Option<&rmsdk::InitDiag>) {
    let fields: [(&str, f64); 27] = [
        ("peak_core_voltage", r.peak_core_voltage),
        ("peak_core_voltage_1", r.peak_core_voltage_1),
        ("soc_voltage", r.soc_voltage),
        ("temperature", r.temperature),
        ("avg_core_voltage", r.avg_core_voltage),
        ("avg_core_voltage_1", r.avg_core_voltage_1),
        ("peak_speed", r.peak_speed),
        ("ppt_limit", f64::from(r.ppt_limit)),
        ("ppt_value", f64::from(r.ppt_value)),
        ("tdc_limit_vdd", f64::from(r.tdc_limit_vdd)),
        ("tdc_value_vdd", f64::from(r.tdc_value_vdd)),
        ("tdc_value_vdd_1", f64::from(r.tdc_value_vdd_1)),
        ("edc_limit_vdd", f64::from(r.edc_limit_vdd)),
        ("edc_value_vdd", f64::from(r.edc_value_vdd)),
        ("edc_value_vdd_1", f64::from(r.edc_value_vdd_1)),
        ("chtc_limit", f64::from(r.chtc_limit)),
        ("fclk_p0_freq", f64::from(r.fclk_p0_freq)),
        ("cclk_fmax", f64::from(r.cclk_fmax)),
        ("tdc_limit_soc", f64::from(r.tdc_limit_soc)),
        ("tdc_value_soc", f64::from(r.tdc_value_soc)),
        ("edc_limit_soc", f64::from(r.edc_limit_soc)),
        ("edc_value_soc", f64::from(r.edc_value_soc)),
        ("vddcr_vdd_power", f64::from(r.vddcr_vdd_power)),
        ("vddcr_soc_power", f64::from(r.vddcr_soc_power)),
        ("tdc_limit_ccd", f64::from(r.tdc_limit_ccd)),
        ("tdc_value_ccd", f64::from(r.tdc_value_ccd)),
        ("edc_limit_ccd", f64::from(r.edc_limit_ccd)),
    ];
    j.begin(None);
    j.int("t_s", i64::from(i));
    j.int("core_count", i64::from(r.core_count));
    j.int("array_flags", i64::from(r.array_flags));
    for (name, v) in fields {
        j.num(name, v);
    }
    j.begin_array("minus_one");
    for (name, v) in fields {
        if v == -1.0 {
            j.item_str(name);
        }
    }
    j.end_array();
    if let Some(d) = diag {
        diag_json(j, "read_diag", d);
    }
    j.end();
}

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // M0b.5c: the workstation helper sets its configuration's DLL search itself (restricted like below,
    // restricted with wkscli.dll preloaded, or the default search, BC-64), so it is dispatched before the
    // restriction; nothing is loaded before it. It never reaches the SDK code paths.
    if raw.first().map(String::as_str) == Some("--wksta-helper") {
        return ExitCode::from(wksta_diag::main(true, raw.get(1..).unwrap_or_default()));
    }
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("rm_probe: cannot restrict the DLL search path: {e}");
        return ExitCode::from(EXIT_FAILED);
    }
    if raw.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if raw.first().map(String::as_str) == Some("--wksta-diag") {
        return ExitCode::from(wksta_diag::main(false, raw.get(1..).unwrap_or_default()));
    }
    let args = match parse_args(&raw) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("rm_probe: {e}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    ExitCode::from(if args.check_pins {
        let (lines, ok) = check_pins(&args.pins);
        for line in &lines {
            println!("{line}");
        }
        if ok { 0 } else { EXIT_HELPER_FAILED }
    } else if args.helper {
        helper(&args)
    } else {
        coordinator(&args)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn base() -> Vec<String> {
        [
            "--out-dir",
            "C:\\ProgramData\\Perfy\\probe",
            "--sdk-dir",
            "C:\\Program Files\\AMD\\SDK\\bin",
            "--driver-service",
            "AMDRyzenMasterDriverV32",
            "--driver-sha256",
            H,
            "--device-sha256",
            H,
            "--device-version",
            "3.1.1.5478",
            "--platform-sha256",
            H,
            "--platform-version",
            "3.1.1.5478",
            "--signer",
            "Advanced Micro Devices, Inc.",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
    }

    #[test]
    fn complete_pins_parse() {
        let a = parse_args(&base()).unwrap();
        assert!(!a.helper);
        assert_eq!((a.idle_s, a.load_s, a.threads), (60, 60, 32));
        assert_eq!(a.pins.device_version, [3, 1, 1, 5478]);
        assert_eq!(a.pins.driver_sha256[0], 0x01);
    }

    #[test]
    fn missing_or_malformed_pins_are_refused() {
        for (i, bad) in [
            (7, "abc"),
            (11, "3.1.1"),
            (3, "C:\\a\\..\\b"),
            (1, "relative\\dir"),
            (5, "Name With Space"),
        ] {
            let mut a = base();
            a[i] = bad.to_owned();
            assert!(parse_args(&a).is_err(), "{bad}");
        }
        let mut a = base();
        a.truncate(16);
        assert!(parse_args(&a).is_err(), "signer missing");
        let mut a = base();
        a.extend(["--sdk-dir".to_owned(), "C:\\x".to_owned()]);
        assert!(parse_args(&a).is_err(), "duplicate option");
        let mut a = base();
        a.extend(["--bogus".to_owned(), "1".to_owned()]);
        assert!(parse_args(&a).is_err(), "unknown option");
    }

    /// SG1A-F02: the DLLs are in the SDK's bin folder; a pin naming the SDK folder itself is refused.
    #[test]
    fn the_sdk_dir_must_be_the_bin_folder() {
        let mut a = base();
        a[3] = "C:\\Program Files\\AMD\\RyzenMasterMonitoringSDK".to_owned();
        let e = parse_args(&a).unwrap_err();
        assert!(e.contains("bin folder"), "{e}");
        a[3] = "C:\\Program Files\\AMD\\RyzenMasterMonitoringSDK\\BIN".to_owned();
        assert!(parse_args(&a).is_ok());
        a[3] = "C:\\Program Files\\AMD\\RyzenMasterMonitoringSDK\\bin-prebuilt".to_owned();
        assert!(parse_args(&a).is_err());
    }

    #[test]
    fn check_pins_mode_parses_without_an_output_folder() {
        let mut a: Vec<String> = base().split_off(2);
        a.insert(0, "--check-pins".to_owned());
        let parsed = parse_args(&a).unwrap();
        assert!(parsed.check_pins && !parsed.helper);
        assert_eq!(parsed.pins, parse_args(&base()).unwrap().pins);
        let mut b = base();
        b.push("--check-pins".to_owned());
        assert!(
            parse_args(&b).unwrap().check_pins,
            "the batch arguments are accepted"
        );
        b.push("--helper".to_owned());
        assert!(
            parse_args(&b).is_err(),
            "--helper and --check-pins together"
        );
    }

    /// SG1A-F02: the check reports every item (it does not stop at the first failure) and fails when
    /// the files do not hold the pins; nothing is loaded.
    #[test]
    fn check_pins_reports_every_failed_item() {
        let mut a = parse_args(&base()).unwrap();
        a.pins.driver_service = "PerfyNoSuchDriver0f3a".to_owned();
        a.pins.sdk_dir = "C:\\PerfyNoSuchSdk0f3a\\bin".to_owned();
        let (lines, ok) = check_pins(&a.pins);
        assert!(!ok);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines.iter().all(|l| l.starts_with("FAILED")), "{lines:?}");
        assert!(lines[1].contains("Device.dll") && lines[2].contains("Platform.dll"));
        let loaded = perfy_win::vendor::loaded_modules().unwrap();
        assert!(!loaded.iter().any(|m| m.contains("PerfyNoSuchSdk0f3a")));
    }

    #[test]
    fn helper_arguments_round_trip() {
        let a = parse_args(&base()).unwrap();
        let h = helper_args(&a, "C:\\out\\h.json", 5, variant("relaxed").unwrap());
        let parsed = parse_args(&h).unwrap();
        assert!(parsed.helper);
        assert_eq!(parsed.variant.name, "relaxed");
        assert_eq!(parsed.pins, a.pins);
        assert_eq!(parsed.idle_s, 5);
    }

    /// M0b.5b: the default is the batch-1 set; lists are validated; each variant relaxes what its name
    /// says and nothing else.
    #[test]
    fn variants_parse_and_relax_only_what_they_name() {
        let a = parse_args(&base()).unwrap();
        let names: Vec<&str> = a.variants.iter().map(|v| v.name).collect();
        assert_eq!(names, ["enabled-set", "strict"]);
        assert_eq!(a.variant.name, "enabled-set");
        let mut b = base();
        b.extend([
            "--variants".to_owned(),
            "enabled-set,no-com-preset,base-priority,relaxed,dyncode".to_owned(),
        ]);
        assert_eq!(parse_args(&b).unwrap().variants.len(), 5);
        for bad in ["enabled-set,enabled-set", "nope", "strict,dyncode", ""] {
            let mut c = base();
            c.extend(["--variants".to_owned(), bad.to_owned()]);
            assert!(parse_args(&c).is_err(), "{bad}");
        }
        let mut c = base();
        c.extend(["--variant".to_owned(), "relaxed".to_owned()]);
        assert!(parse_args(&c).is_err(), "--variant is for helpers");

        let v1 = variant("enabled-set").unwrap();
        assert!(v1.com_preset && v1.extra_privileges.is_empty() && !v1.system_environment);
        assert_eq!(
            (v1.mitigations, v1.cpu_percent),
            (Mitigations::EnabledSet, 25)
        );
        let differs = |v: &Variant| {
            [
                v.com_preset != v1.com_preset,
                v.extra_privileges != v1.extra_privileges,
                v.mitigations != v1.mitigations,
                v.cpu_percent != v1.cpu_percent,
                v.system_environment != v1.system_environment,
                v.preload != v1.preload,
            ]
            .iter()
            .filter(|d| **d)
            .count()
        };
        assert_eq!(differs(variant("no-com-preset").unwrap()), 1);
        assert_eq!(differs(variant("base-priority").unwrap()), 1);
        assert_eq!(differs(variant("dyncode").unwrap()), 1);
        assert_eq!(differs(variant("preload").unwrap()), 1);
        assert!(variant("preload").unwrap().preload);
        assert_eq!(differs(variant("relaxed").unwrap()), 5);
        for v in &VARIANTS {
            assert!(
                !v.extra_privileges.contains(&"SeDebugPrivilege"),
                "no variant keeps SeDebugPrivilege"
            );
            assert_eq!(
                v.extra_privileges,
                v.extra_privileges
                    .iter()
                    .filter(|p| **p == BASE_PRIORITY)
                    .copied()
                    .collect::<Vec<_>>()
                    .as_slice()
            );
        }
        let keep = coordinator_privileges(&parse_args(&b).unwrap().variants);
        assert_eq!(keep, [perfy_win::privilege::KEPT, BASE_PRIORITY]);
        assert_eq!(
            coordinator_privileges(&a.variants),
            [perfy_win::privilege::KEPT]
        );
    }

    #[test]
    fn helper_environments_are_minimal_unless_the_variant_relaxes_them() {
        let lookup = |n: &str| match n {
            "SystemRoot" => Some("C:\\Windows".to_owned()),
            "SystemDrive" => Some("C:".to_owned()),
            "TEMP" => Some("C:\\Windows\\TEMP".to_owned()),
            "USERNAME" => Some("someone".to_owned()),
            _ => None,
        };
        let v1 = helper_environment(variant("enabled-set").unwrap(), lookup).unwrap();
        assert_eq!(
            v1,
            [
                ("SystemRoot".to_owned(), "C:\\Windows".to_owned()),
                (
                    "PATH".to_owned(),
                    "C:\\Windows\\System32;C:\\Windows".to_owned()
                )
            ]
        );
        let relaxed = helper_environment(variant("relaxed").unwrap(), lookup).unwrap();
        let names: Vec<&str> = relaxed.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["SystemRoot", "PATH", "SystemDrive", "TEMP"]);
        assert!(helper_environment(variant("relaxed").unwrap(), |_| None).is_err());
    }

    /// The process-default mitigation words are accepted at creation: a System32 program runs in the
    /// relaxed variant's job with them and with the relaxed environment.
    #[test]
    fn the_relaxed_variant_creates_a_process() {
        let v = variant("relaxed").unwrap();
        let env = helper_environment(v, |n| std::env::var(n).ok()).unwrap();
        let env: Vec<(&str, &str)> = env.iter().map(|(k, x)| (k.as_str(), x.as_str())).collect();
        let root = std::env::var("SystemRoot").unwrap();
        let cmd = format!("{root}\\System32\\cmd.exe");
        let job = perfy_win::helper::Job::new(perfy_win::helper::JobLimits::helper(v.cpu_percent))
            .unwrap();
        let h = perfy_win::helper::spawn(
            &cmd,
            &["/d", "/c", "exit 7"],
            &root,
            &env,
            &job,
            v.mitigations.policy(),
        )
        .unwrap();
        assert_eq!(h.wait(30_000).unwrap(), Some(7));
        assert_eq!(Mitigations::ProcessDefault.policy(), [0, 0]);
        assert_ne!(
            Mitigations::EnabledSet.policy(),
            Mitigations::DynamicCodeProhibited.policy()
        );
    }

    /// BC-77: the PDH Energy Meter power is in milliwatts; batch 3's idle package reading of 80 813 is 80.8 W.
    #[test]
    fn energy_meter_power_is_converted_to_watts() {
        assert!((watts_from_pdh_power(80_813.044) - 80.813_044).abs() < 1e-9);
        assert_eq!(
            csv_row("v", 1.0, "idle", Some(watts_from_pdh_power(80_813.044))),
            "v,1.0,idle,80.813\n"
        );
    }

    #[test]
    fn json_and_csv_are_locale_free_and_valid() {
        let mut j = Json::default();
        j.begin(None);
        j.str("a", "q\"\\\u{e9}");
        j.num("n", 1.23456);
        j.num("inf", f64::INFINITY);
        j.begin_array("l");
        j.item_str("x");
        j.item_str("y");
        j.end_array();
        j.end();
        assert_eq!(
            j.into_string(),
            "{\"a\":\"q\\\"\\\\\\u00e9\",\"n\":1.235,\"inf\":null,\"l\":[\"x\",\"y\"]}"
        );
        assert_eq!(
            csv_row("v", 1.25, "idle", Some(42.5)),
            "v,1.2,idle,42.500\n"
        );
        assert_eq!(csv_row("v", 2.0, "load", None), "v,2.0,load,\n");
    }

    /// SG1A-F03: the comparison after each helper reports a driver start and a failed snapshot.
    #[test]
    fn side_effects_cover_driver_starts_and_failed_snapshots() {
        use perfy_win::scm::{RUNNING, ServiceConfig, ServiceEntry};
        let drv = |state| ServiceEntry {
            name: "OtherDrv".to_owned(),
            kind: 1,
            state,
            config: Ok(("\\SystemRoot\\x.sys".to_owned(), 3)),
        };
        let config = ServiceConfig {
            image_path: "\\??\\C:\\WINDOWS\\system32\\x.sys".to_owned(),
            start_type: 2,
            kind: 1,
            state: RUNNING,
        };
        let pinned = Ok(Some(config.clone()));
        let quiet = side_effects(
            &Ok(vec![drv(1)]),
            &Ok(vec![drv(1)]),
            &pinned,
            &pinned,
            "OtherDrv",
        );
        assert!(quiet.side_effects.is_empty(), "{quiet:?}");
        let started = side_effects(
            &Ok(vec![drv(1)]),
            &Ok(vec![drv(RUNNING)]),
            &pinned,
            &pinned,
            "OtherDrv",
        );
        assert_eq!(
            started.side_effects,
            ["service OtherDrv changed state (1 to 4)"]
        );
        let failed = side_effects(
            &Ok(vec![drv(1)]),
            &Err(perfy_win::Error::last("test")),
            &pinned,
            &Ok(None),
            "OtherDrv",
        );
        assert_eq!(failed.side_effects.len(), 2, "{failed:?}");
        let mut moved = config;
        moved.image_path = "\\??\\C:\\x.sys".to_owned();
        let changed = side_effects(
            &Ok(vec![]),
            &Ok(vec![]),
            &pinned,
            &Ok(Some(moved)),
            "OtherDrv",
        );
        assert_eq!(changed.side_effects, ["the driver image path changed"]);
    }

    /// SG1S-F03: a direct registry write to a service key between two snapshots is a side effect, and
    /// so is a failed registry snapshot; the real key compares equal to itself.
    #[test]
    fn registry_writes_and_failed_registry_snapshots_are_side_effects() {
        use perfy_win::svcreg::{RegValue, ServiceKey};
        let drv = |image: &str, last_write| ServiceKey {
            name: "OtherDrv".to_owned(),
            last_write,
            values: [
                RegValue::Data {
                    kind: 2,
                    data: image.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                },
                RegValue::Data {
                    kind: 4,
                    data: 3u32.to_le_bytes().to_vec(),
                },
                RegValue::Data {
                    kind: 4,
                    data: 1u32.to_le_bytes().to_vec(),
                },
                RegValue::Missing,
            ],
            open_error: None,
        };
        let before = Ok(vec![drv("\\SystemRoot\\x.sys", 1)]);
        assert!(registry_side_effects(&before, &before, "OtherDrv").is_empty());
        let redirected = Ok(vec![drv("\\??\\C:\\Users\\x\\x.sys", 2)]);
        assert_eq!(
            registry_side_effects(&before, &redirected, "OtherDrv"),
            ["service key OtherDrv changed its ImagePath"]
        );
        let written = Ok(vec![drv("\\SystemRoot\\x.sys", 2)]);
        assert_eq!(
            registry_side_effects(&before, &written, "OtherDrv"),
            ["service key OtherDrv was written (last-write time)"]
        );
        let added = Ok(vec![drv("\\SystemRoot\\x.sys", 1), {
            let mut k = drv("\\SystemRoot\\y.sys", 1);
            k.name = "NewDrv".to_owned();
            k
        }]);
        assert_eq!(
            registry_side_effects(&before, &added, "OtherDrv"),
            ["new service key NewDrv"]
        );
        assert_eq!(
            registry_side_effects(&before, &Err(perfy_win::Error::last("test")), "OtherDrv"),
            ["a service registry snapshot failed"]
        );
        let real = perfy_win::svcreg::snapshot();
        assert!(registry_side_effects(&real, &real, "OtherDrv").is_empty());
    }

    /// SG1A-F04: the audit record lists this process's modules; a foreign install folder is refused
    /// and recorded.
    #[test]
    fn the_module_audit_is_recorded() {
        let exe = std::env::current_exe().unwrap();
        let dir = exe.parent().unwrap().to_str().unwrap().to_owned();
        let dir = dir.strip_prefix("\\\\?\\").unwrap_or(&dir).to_owned();
        let mut j = Json::default();
        j.begin(None);
        assert!(audit_json(&mut j, "m", &dir, &[]));
        assert!(!audit_json(&mut j, "n", "C:\\PerfyNoSuchFolder", &[]));
        j.end();
        let text = j.into_string();
        assert!(text.contains("ntdll.dll"), "{text}");
        assert!(text.contains("\"n\":\"refused: foreign module"), "{text}");
    }

    /// M0b.5b: the diagnostics record names the stage, keeps Init's value and last error, and places an
    /// event's origin in its module by file name only.
    #[test]
    fn the_init_diagnostics_are_recorded_without_folders() {
        let mut d = rmsdk::InitDiag::zeroed();
        d.diag_version = rmsdk::DIAG_VERSION;
        d.stage = rmsdk::STAGE_INIT;
        d.result = 3;
        d.init_returned = 0;
        d.last_error = 5;
        d.init_ms = 120;
        d.events_seen = 2;
        d.events_stored = 2;
        d.events[0].kind = rmsdk::EVENT_DEBUG_STRING;
        d.events[0].code = 0x4001_0006;
        d.events[0].text[..3].copy_from_slice(b"abc");
        d.events[1].kind = rmsdk::EVENT_EXCEPTION;
        d.events[1].code = 0xE06D_7363;
        d.events[1].origin =
            u64::try_from(the_init_diagnostics_are_recorded_without_folders as *const () as usize)
                .unwrap();
        let mut j = Json::default();
        j.begin(None);
        diag_json(&mut j, "init_diag", &d);
        j.end();
        let text = j.into_string();
        assert!(text.contains("{\"init_diag\":{\"diag_version\":1,\"stage\":\"Init\",\"result\":3,\"init_returned\":0,\"last_error\":5,\"init_ms\":120,\"device_type\":\"none\""), "{text}");
        assert!(
            text.contains("{\"kind\":\"debug_string\",\"code\":\"0x40010006\",\"text\":\"abc\"}"),
            "{text}"
        );
        assert!(
            text.contains("\"code\":\"0xE06D7363\",\"module\":\"rm_probe-"),
            "{text}"
        );
        assert!(!text.contains('\\'), "no folder: {text}");
    }

    /// #148: a read's diagnostics go under `read_diag` with the read stage, inside the sample.
    #[test]
    fn a_failing_read_records_its_diagnostics_under_read_diag() {
        let mut d = rmsdk::InitDiag::zeroed();
        d.diag_version = rmsdk::DIAG_VERSION;
        d.stage = rmsdk::STAGE_READ;
        d.result = 5;
        d.last_error = 31;
        d.events_seen = 1;
        d.events_stored = 1;
        d.events[0].kind = rmsdk::EVENT_DEBUG_STRING;
        d.events[0].code = 0x4001_0006;
        d.events[0].text[..4].copy_from_slice(b"busy");
        let mut j = Json::default();
        j.begin(None);
        j.begin_array("samples");
        sample_json(&mut j, 0, &rmsdk::CpuRecord::zeroed(), Some(&d));
        j.end_array();
        j.end();
        let text = j.into_string();
        assert!(
            text.contains("\"read_diag\":{\"diag_version\":1,\"stage\":\"GetCPUParameters\",\"result\":5,\"init_returned\":-1,\"last_error\":31"),
            "{text}"
        );
        assert!(text.contains("\"text\":\"busy\""), "{text}");
    }

    /// #148: the identity getters are recorded with their statuses; a value only with status 0.
    #[test]
    fn the_identity_records_statuses_and_only_valid_values() {
        let render = |id| {
            let mut j = Json::default();
            j.begin(None);
            identity_json(&mut j, id);
            j.end();
            j.into_string()
        };
        let id = rmsdk::CpuIdentity {
            core_count_status: 0,
            core_count: 16,
            family_status: 4,
            family: 99,
            model_status: -1,
            model: 7,
            stepping_status: rmsdk::NOT_CALLED,
            stepping: 0,
        };
        assert_eq!(
            render(Ok(Ok(id))),
            "{\"identity\":{\"core_count_status\":0,\"core_count\":16,\"family_status\":4,\"model_status\":-1,\"stepping_status\":\"not called\"}}"
        );
        assert_eq!(
            render(Ok(Err(rmsdk::ShimError::CppException))),
            "{\"identity\":{\"error\":\"CppException\"}}"
        );
        assert_eq!(
            render(Err(r"Global\Access_PCI held for the whole wait".to_owned())),
            "{\"identity\":{\"skipped\":\"Global\\\\Access_PCI held for the whole wait\"}}"
        );
    }

    /// #148 (review M1): the probe creates the PCI mutex with the broker's descriptor.
    #[test]
    fn the_probe_creates_the_pci_mutex_as_the_broker_does() {
        assert!(
            include_str!("broker/host.rs").contains(&format!(
                "pub const BUS_MUTEX_SDDL: &str = \"{PCI_MUTEX_SDDL}\";"
            )),
            "rm_probe's PCI_MUTEX_SDDL differs from broker::host::BUS_MUTEX_SDDL"
        );
    }

    /// #148 (DEC-107 D3 B): the probe calls the SDK only while the PCI mutex is held, and skips the call when
    /// another holder keeps it for the whole wait.
    #[test]
    fn os_sdk_calls_run_only_while_the_pci_mutex_is_held() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("Local\\perfy-test-{}-{nanos:x}-probe", std::process::id());
        let me = perfy_win::token::process_user_sid().unwrap();
        let (m, _) =
            perfy_win::busmutex::BusMutex::create(&name, &format!("D:(A;;0x1F0001;;;{me})"))
                .unwrap();
        assert_eq!(with_pci(&m, || 7), Ok(7));
        // Another thread holds it longer than PCI_WAIT: the call is skipped, not made.
        let (taken, release) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
        let other = name.clone();
        let holder = std::thread::spawn(move || {
            let m = perfy_win::busmutex::BusMutex::open(&other)
                .unwrap()
                .unwrap();
            let held = m.wait(PCI_WAIT).unwrap();
            taken.0.send(()).unwrap();
            release.1.recv().unwrap();
            drop(held);
        });
        taken.1.recv().unwrap();
        let mut called = false;
        let r = with_pci(&m, || called = true);
        assert_eq!(r, Err(format!("{name} held for the whole wait")));
        assert!(!called);
        release.0.send(()).unwrap();
        holder.join().unwrap();
    }

    #[test]
    fn os_checks_run_without_loading_netapi32() {
        let mut j = Json::default();
        j.begin(None);
        os_checks_json(&mut j);
        j.end();
        let text = j.into_string();
        assert!(text.contains("\"workstation\":true"), "{text}");
        if !perfy_win::dll::is_loaded("netapi32.dll") {
            assert!(
                text.contains("\"netwksta\":\"netapi32 not loaded\""),
                "{text}"
            );
        }
    }

    #[test]
    fn a_missing_driver_service_is_driver_not_running() {
        let mut a = parse_args(&base()).unwrap();
        a.pins.driver_service = "PerfyNoSuchDriver0f3a".to_owned();
        let e = driver_preflight(&a.pins).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");
    }
}
