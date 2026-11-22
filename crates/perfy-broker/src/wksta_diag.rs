//! `rm_probe --wksta-diag` (M0b.5c, docs/design/security-architecture.md section 8.1): why
//! `NetWkstaGetInfo(NULL, 100)` returned 87 (ERROR_INVALID_PARAMETER) in every batch-2 helper, which made
//! the Ryzen Master SDK's `CPlatform::Init` fail before it reached Device.dll, and whether the fix found
//! non-elevated (BC-64: load `wkscli.dll` from System32 before the call) holds as SYSTEM and as the elevated
//! administrator, with the helper's token and job.
//!
//! No vendor code: neither this coordinator nor its helpers load an SDK DLL or the shim. The only call under
//! test is `NetWkstaGetInfo(NULL, level)` for levels 100 and 102 (version fields only), through
//! `netapi32.dll` loaded explicitly from System32 (`perfy_win::oscheck::load_netapi32`; no static import).
//!
//! Coordinator (`--wksta-diag <out.json> --configs <id,...> [--sweep]`): keeps its token as it was given (it
//! must, so that a helper can start with the full token) and the restricted DLL search of `main()`, records
//! its own token, job membership and the two calls, then runs one helper (`--wksta-helper <id> --out <file>`,
//! this executable) per configuration, in order, each to its end or its 15 s limit: nothing stops early. With
//! `--sweep` it then runs one helper per privilege of its own token, keeping only SeChangeNotifyPrivilege and
//! that privilege, with `wkscli.dll` preloaded (configurations `K-<privilege>`), within a 120 s budget. Each
//! helper writes its record as a new file next to the result; the coordinator embeds it after a structural
//! check, and writes the result as a new file.
//!
//! Helper (dispatched after `main()` turned the loader's error dialogs off, item 414, and before it restricts the
//! DLL search): records its error mode, sets its configuration's DLL search
//! (restricted to System32 as every Perfy binary, the same plus `wkscli.dll` loaded from System32, or the
//! default search), applies its token treatment (none, or every privilege removed but SeChangeNotifyPrivilege
//! and the configuration's extra ones, which it enables), then records its token (account class, never a SID
//! of a person; integrity level; privileges; well-known groups), its job membership, where `netapi32.dll` was
//! loaded from, and both calls with status, `GetLastError` and duration.

use crate::Json;
use std::time::{Duration, Instant};

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

/// Per-helper wait before the helper is ended and recorded as a timeout.
const HELPER_LIMIT: Duration = Duration::from_secs(15);
/// The sweep stops starting helpers once the run has lasted this long (recorded as skipped).
const SWEEP_BUDGET: Duration = Duration::from_secs(120);
/// Largest helper record the coordinator embeds.
const MAX_RECORD: usize = 64 * 1024;

/// The account a configuration is meant to run under (the step script chooses how it starts the
/// coordinator; the helper records what it actually got).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    /// LocalSystem, from the staged SYSTEM task.
    System,
    /// The elevated administrator of the staged session (administrator protection: a system-managed
    /// account), the step script starting the coordinator directly.
    Admin,
}

impl Account {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Admin => "admin",
        }
    }
}

/// One helper configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub id: String,
    /// `None`: the token as inherited, every privilege kept. `Some(extra)`: every privilege removed but
    /// SeChangeNotifyPrivilege and `extra` (enabled), as the M4b helper does with an empty `extra`.
    pub keep: Option<Vec<String>>,
    /// In a helper job (kill on close, one active process, 256 MiB, die on unhandled exception, 25 % CPU),
    /// the job of the batch-2 helpers.
    pub job: bool,
    /// Started like an ordinary child: the coordinator's whole environment and the image's default
    /// mitigations. Otherwise the batch-2 helper's: SystemRoot and a System32-only PATH, the enabled
    /// mitigation set. The restricted child-process policy applies to both.
    pub natural: bool,
    /// The account the configuration is meant for; `None` for sweep configurations (the run's account).
    pub account: Option<Account>,
    /// The helper's DLL search when it calls.
    pub dll: DllSearch,
}

/// The DLL search of a helper (BC-64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DllSearch {
    /// `SetDefaultDllDirectories(System32)`, as every Perfy binary and every batch-2 helper.
    Restricted,
    /// Restricted, then `wkscli.dll` loaded from System32 (the fix candidate for the M4b helper).
    Preloaded,
    /// The default search, never restricted (control for the cause; `wkscli.dll` then resolves from the
    /// executable's folder or System32, and the staged executable's folder is admin-only).
    Default,
}

impl DllSearch {
    pub fn name(self) -> &'static str {
        match self {
            Self::Restricted => "restricted",
            Self::Preloaded => "restricted+wkscli-preloaded",
            Self::Default => "default",
        }
    }
}

/// The privilege the server side of an RPC call needs to impersonate its client; the one privilege of
/// the stripped token whose absence changes what a SYSTEM thread can do with a token it is handed.
pub const IMPERSONATE: &str = "SeImpersonatePrivilege";

fn config(
    id: &str,
    keep: Option<&[&str]>,
    job: bool,
    natural: bool,
    account: Account,
    dll: DllSearch,
) -> Config {
    Config {
        id: id.to_owned(),
        keep: keep.map(|k| k.iter().map(|p| (*p).to_owned()).collect()),
        job,
        natural,
        account: Some(account),
        dll,
    }
}

/// The configuration table (security-architecture.md 8.1, M0b.5c): C0-C8 as specified for batch 3, with
/// the restricted DLL search of the batch-2 helpers; P0-P8 the same with `wkscli.dll` preloaded; U4 the
/// batch-2 helper (C4) with the default search. C6 and P6 are not defined: no other privilege is named by
/// the workstation service's access rules (see the section).
pub fn table() -> Vec<Config> {
    use Account::{Admin, System};
    use DllSearch::{Default, Preloaded, Restricted};
    /// Number suffix, kept privileges, job, natural start, account.
    type Shape = (
        &'static str,
        Option<&'static [&'static str]>,
        bool,
        bool,
        Account,
    );
    let shapes: [Shape; 8] = [
        // 0: reference, started like any child of the SYSTEM task.
        ("0", None, false, true, System),
        // 1: full SYSTEM token, no job, the batch-2 environment and mitigations.
        ("1", None, false, false, System),
        // 2: privileges removed as the helper does, no job.
        ("2", Some(&[]), false, false, System),
        // 3: full token in the helper job.
        ("3", None, true, false, System),
        // 4: privileges removed, in the job: the batch-2 helper.
        ("4", Some(&[]), true, false, System),
        // 5: 4 keeping SeImpersonatePrivilege.
        ("5", Some(&[IMPERSONATE]), true, false, System),
        // 7: the elevated administrator, full token, no job.
        ("7", None, false, false, Admin),
        // 8: the elevated administrator, privileges removed, in the job (the M4b helper shape).
        ("8", Some(&[]), true, false, Admin),
    ];
    let mut out = Vec::new();
    for (prefix, dll) in [("C", Restricted), ("P", Preloaded)] {
        for (n, keep, job, natural, account) in shapes {
            out.push(config(
                &format!("{prefix}{n}"),
                keep,
                job,
                natural,
                account,
                dll,
            ));
        }
    }
    out.push(config("U4", Some(&[]), true, false, System, Default));
    out
}

/// A privilege name as `LookupPrivilegeNameW` returns it: `Se<letters>Privilege`, at most 64 characters.
fn is_privilege_name(name: &str) -> bool {
    name.len() <= 64
        && name
            .strip_prefix("Se")
            .and_then(|r| r.strip_suffix("Privilege"))
            .is_some_and(|mid| !mid.is_empty() && mid.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// The sweep configuration keeping SeChangeNotifyPrivilege and `privilege` only, without a job, with
/// `wkscli.dll` preloaded (with the restricted search alone every call fails with 87, BC-64).
pub fn sweep_config(privilege: &str) -> Option<Config> {
    is_privilege_name(privilege).then(|| Config {
        id: format!("K-{privilege}"),
        keep: Some(vec![privilege.to_owned()]),
        job: false,
        natural: false,
        account: None,
        dll: DllSearch::Preloaded,
    })
}

/// The configuration named `id`: a table entry or `K-<privilege>`.
pub fn lookup(id: &str) -> Option<Config> {
    if let Some(p) = id.strip_prefix("K-") {
        return sweep_config(p);
    }
    table().into_iter().find(|c| c.id == id)
}

/// Parses `--configs`: table IDs, comma-separated, no duplicate, at least one.
pub fn parse_configs(text: &str) -> Result<Vec<Config>, String> {
    let mut out: Vec<Config> = Vec::new();
    for id in text.split(',') {
        let c = table()
            .into_iter()
            .find(|c| c.id == id)
            .ok_or(format!("unknown configuration {id:?}"))?;
        if out.iter().any(|o| o.id == c.id) {
            return Err(format!("configuration {id} is given twice"));
        }
        out.push(c);
    }
    Ok(out)
}

/// The sweep: one configuration per privilege of `privileges` but SeChangeNotifyPrivilege, in order.
pub fn sweep(privileges: &[String]) -> Vec<Config> {
    privileges
        .iter()
        .filter(|p| !p.eq_ignore_ascii_case(perfy_win::privilege::KEPT))
        .filter_map(|p| sweep_config(p))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Coordinator {
        out: String,
        configs: Vec<Config>,
        sweep: bool,
    },
    Helper {
        config: Config,
        out: String,
    },
}

/// A result path: plain absolute, ending in `.json`, file name of `[A-Za-z0-9._-]` only.
fn result_path(path: &str) -> bool {
    let name = path.rsplit('\\').next().unwrap_or("");
    crate::plain_path(path)
        && name.len() > 5
        && name.to_ascii_lowercase().ends_with(".json")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The record file of the helper running `id` for the result `out`: `<out without .json>-<id>.json`.
pub fn helper_out(out: &str, id: &str) -> String {
    let stem = out.get(..out.len().saturating_sub(5)).unwrap_or(out);
    format!("{stem}-{id}.json")
}

/// Parses the arguments after `--wksta-diag` (coordinator) or `--wksta-helper` (helper).
pub fn parse(helper: bool, args: &[String]) -> Result<Mode, String> {
    let mut it = args.iter();
    let first = it
        .next()
        .ok_or("--wksta-diag needs <out.json>; --wksta-helper needs <configuration>")?;
    let mut configs = None;
    let mut out = None;
    let mut sweep = false;
    while let Some(a) = it.next() {
        match a.as_str() {
            "--sweep" if !helper && !sweep => sweep = true,
            "--configs" if !helper && configs.is_none() => {
                configs = Some(it.next().ok_or("--configs needs a value")?);
            }
            "--out" if helper && out.is_none() => {
                out = Some(it.next().ok_or("--out needs a value")?)
            }
            other => return Err(format!("unexpected or repeated argument {other:?}")),
        }
    }
    if helper {
        let config = lookup(first).ok_or(format!("unknown configuration {first:?}"))?;
        let out = out.ok_or("--out is required")?;
        if !result_path(out) {
            return Err("--out must be a plain absolute path to a .json file".to_owned());
        }
        return Ok(Mode::Helper {
            config,
            out: out.clone(),
        });
    }
    if !result_path(first) {
        return Err("the result must be a plain absolute path to a .json file".to_owned());
    }
    Ok(Mode::Coordinator {
        out: first.clone(),
        configs: parse_configs(configs.ok_or("--configs is required")?)?,
        sweep,
    })
}

/// What the diagnostic records of a token: no SID of a person, only well-known ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenDescription {
    /// `system`, `local-service`, `network-service` or `other`.
    pub account: &'static str,
    pub elevated: bool,
    pub elevation_type: i32,
    /// `untrusted`, `low`, `medium`, `medium-plus`, `high`, `system`, `protected`, or `S-1-16-<n>`.
    pub integrity: String,
    pub session_id: u32,
    /// `<name>:enabled` or `<name>:disabled`, in token order.
    pub privileges: Vec<String>,
    /// `<well-known group>:enabled|deny-only|disabled`, for the groups of [`WELL_KNOWN_GROUPS`] present.
    pub groups: Vec<String>,
}

/// The groups recorded by name (others are not recorded).
pub const WELL_KNOWN_GROUPS: [(&str, &str); 9] = [
    ("S-1-5-32-544", "Administrators"),
    ("S-1-5-32-545", "Users"),
    ("S-1-5-18", "SYSTEM"),
    ("S-1-5-11", "Authenticated Users"),
    ("S-1-1-0", "Everyone"),
    ("S-1-2-0", "LOCAL"),
    ("S-1-5-6", "SERVICE"),
    ("S-1-5-4", "INTERACTIVE"),
    ("S-1-5-2", "NETWORK"),
];

/// `SE_PRIVILEGE_ENABLED`, `SE_GROUP_ENABLED` and `SE_GROUP_USE_FOR_DENY_ONLY` (winnt.h).
const PRIVILEGE_ENABLED: u32 = 0x2;
const GROUP_ENABLED: u32 = 0x4;
const GROUP_DENY_ONLY: u32 = 0x10;

fn integrity_name(sid: Option<&str>) -> String {
    match sid {
        Some("S-1-16-0") => "untrusted".to_owned(),
        Some("S-1-16-4096") => "low".to_owned(),
        Some("S-1-16-8192") => "medium".to_owned(),
        Some("S-1-16-8448") => "medium-plus".to_owned(),
        Some("S-1-16-12288") => "high".to_owned(),
        Some("S-1-16-16384") => "system".to_owned(),
        Some("S-1-16-20480") => "protected".to_owned(),
        Some(other) if other.starts_with("S-1-16-") => other.to_owned(),
        _ => "unknown".to_owned(),
    }
}

/// The recorded description of a token dump.
pub fn describe(t: &perfy_win::process::TokenDump) -> TokenDescription {
    let account = match t.user.as_str() {
        "S-1-5-18" => "system",
        "S-1-5-19" => "local-service",
        "S-1-5-20" => "network-service",
        _ => "other",
    };
    let privileges = t
        .privileges
        .iter()
        .map(|(name, attrs)| {
            let state = if attrs & PRIVILEGE_ENABLED != 0 {
                "enabled"
            } else {
                "disabled"
            };
            format!("{name}:{state}")
        })
        .collect();
    let groups = WELL_KNOWN_GROUPS
        .iter()
        .filter_map(|(sid, name)| {
            let (_, attrs) = t.groups.iter().find(|(g, _)| g == sid)?;
            let state = if attrs & GROUP_DENY_ONLY != 0 {
                "deny-only"
            } else if attrs & GROUP_ENABLED != 0 {
                "enabled"
            } else {
                "disabled"
            };
            Some(format!("{name}:{state}"))
        })
        .collect();
    TokenDescription {
        account,
        elevated: t.elevated,
        elevation_type: t.elevation_type,
        integrity: integrity_name(t.integrity.as_deref()),
        session_id: t.session_id,
        privileges,
        groups,
    }
}

fn token_json(j: &mut Json, t: &perfy_win::Result<TokenDescription>) {
    j.begin(Some("token"));
    match t {
        Ok(t) => {
            j.str("account", t.account);
            j.bool("elevated", t.elevated);
            j.int("elevation_type", i64::from(t.elevation_type));
            j.str("integrity", &t.integrity);
            j.int("session_id", i64::from(t.session_id));
            j.begin_array("privileges");
            for p in &t.privileges {
                j.item_str(p);
            }
            j.end_array();
            j.begin_array("groups");
            for g in &t.groups {
                j.item_str(g);
            }
            j.end_array();
        }
        Err(e) => j.str("error", &e.to_string()),
    }
    j.end();
}

fn job_json(j: &mut Json, m: &perfy_win::Result<perfy_win::helper::JobMembership>) {
    j.begin(Some("job"));
    match m {
        Ok(m) => {
            j.bool("in_job", m.in_job);
            if let Some((flags, active)) = m.limits {
                j.str("limit_flags", &format!("0x{flags:08X}"));
                j.int("active_process_limit", i64::from(active));
            }
        }
        Err(e) => j.str("error", &e.to_string()),
    }
    j.end();
}

/// Records one call (`status`, `last_error`, version, duration) under `key`.
pub fn call_json(j: &mut Json, key: &str, c: &perfy_win::Result<perfy_win::oscheck::WkstaCall>) {
    j.begin(Some(key));
    match c {
        Ok(c) => {
            j.int("status", i64::from(c.status));
            j.int("last_error", i64::from(c.last_error));
            if let Some((major, minor)) = c.version {
                j.int("ver_major", i64::from(major));
                j.int("ver_minor", i64::from(minor));
            }
            j.int("micros", i64::try_from(c.micros).unwrap_or(i64::MAX));
        }
        Err(e) => j.str("error", &e.to_string()),
    }
    j.end();
}

/// The record of the current process: token, job membership, `netapi32.dll` load and both calls.
fn probe_json(j: &mut Json) {
    use perfy_win::oscheck::{NETAPI32, WKSCLI, is_system32_module};
    token_json(j, &perfy_win::process::token_dump().map(|t| describe(&t)));
    job_json(j, &perfy_win::helper::job_membership());
    let root = std::env::var("SystemRoot").unwrap_or_default();
    match perfy_win::oscheck::load_netapi32() {
        Ok(path) => {
            let system32 = is_system32_module(&path, NETAPI32, &root);
            j.bool("netapi32_from_system32", system32);
            if !system32 {
                // Never call into a netapi32.dll from elsewhere (the path itself is not recorded).
                j.str("calls", "skipped: netapi32.dll is not the System32 one");
                return;
            }
        }
        Err(e) => {
            j.str("netapi32_load", &e.to_string());
            return;
        }
    }
    call_json(j, "level_100", &perfy_win::oscheck::workstation_call(100));
    call_json(j, "level_102", &perfy_win::oscheck::workstation_call(102));
    // Whether the delay load of wkscli.dll happened (or the preload stayed), and from where (M0b5C-F01): the
    // folder class only, so that no user folder reaches a result.
    j.bool("wkscli_loaded", perfy_win::dll::is_loaded(WKSCLI));
    let windows = perfy_win::oscheck::system_root().unwrap_or(root);
    let exe_dir = exe_folder().unwrap_or_default();
    for (key, file) in [("wkscli_source", WKSCLI), ("netutils_source", NETUTILS)] {
        let path = perfy_win::dll::loaded_path(file);
        j.str(
            key,
            module_source(path.as_deref(), file, &windows, &exe_dir),
        );
    }
}

/// `netutils.dll`, the other module `netapi32.dll` delay-loads on the `NetWkstaGetInfo` path.
pub const NETUTILS: &str = "netutils.dll";

/// The folder of this executable (without the `\\?\` prefix).
fn exe_folder() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.to_str()?;
    let exe = exe.strip_prefix("\\\\?\\").unwrap_or(exe);
    exe.rsplit_once('\\').map(|(d, _)| d.to_owned())
}

/// Where a module was loaded from: `not loaded`, `system32` (`<windows>\System32\<file>`),
/// `executable-folder` (`<exe_dir>\<file>`) or `other`.
pub fn module_source(path: Option<&str>, file: &str, windows: &str, exe_dir: &str) -> &'static str {
    let Some(path) = path else {
        return "not loaded";
    };
    if perfy_win::oscheck::is_system32_module(path, file, windows) {
        return "system32";
    }
    let path = path.strip_prefix("\\\\?\\").unwrap_or(path);
    if !exe_dir.is_empty() && path.eq_ignore_ascii_case(&format!("{exe_dir}\\{file}")) {
        "executable-folder"
    } else {
        "other"
    }
}

/// Sets the helper's DLL search (before anything else loads) and records it.
fn dll_search_json(j: &mut Json, dll: DllSearch) -> bool {
    use perfy_win::oscheck::{WKSCLI, is_system32_module};
    j.str("dll_search", dll.name());
    if dll == DllSearch::Default {
        return true;
    }
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        j.str("dll_search_error", &e.to_string());
        return false;
    }
    if dll == DllSearch::Preloaded {
        let root = std::env::var("SystemRoot").unwrap_or_default();
        match perfy_win::oscheck::preload_wkscli() {
            Ok(path) => {
                let system32 = is_system32_module(&path, WKSCLI, &root);
                j.bool("wkscli_preloaded_from_system32", system32);
                return system32;
            }
            Err(e) => {
                j.str("wkscli_preload", &e.to_string());
                return false;
            }
        }
    }
    true
}

fn config_json(j: &mut Json, c: &Config) {
    j.str("id", &c.id);
    match &c.keep {
        None => j.str("token_treatment", "full"),
        Some(extra) => {
            j.str("token_treatment", "privileges removed");
            j.begin_array("kept");
            j.item_str(perfy_win::privilege::KEPT);
            for p in extra {
                j.item_str(p);
            }
            j.end_array();
        }
    }
    j.bool("job", c.job);
    j.bool("natural", c.natural);
    j.str("account", c.account.map_or("run", Account::name));
    j.str("dll", c.dll.name());
}

/// `true` when `text` is one JSON object of printable ASCII whose strings, braces and brackets balance:
/// the check before a helper record is embedded in the result.
pub fn is_json_object(text: &str) -> bool {
    if !text.starts_with('{') || !text.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return false;
    }
    let mut stack: Vec<u8> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for (i, b) in text.bytes().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => stack.push(b),
            b'}' | b']' => {
                let open = if b == b'}' { b'{' } else { b'[' };
                if stack.pop() != Some(open) {
                    return false;
                }
                if stack.is_empty() && i + 1 != text.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    stack.is_empty() && !in_string
}

/// The variables of `vars` whose name and value are valid Unicode, and the number of the others, which are
/// left out (M0b5C-F06: `std::env::vars()` panics on them).
pub fn unicode_environment(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> (Vec<(String, String)>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for (name, value) in vars {
        match (name.into_string(), value.into_string()) {
            (Ok(n), Ok(v)) => out.push((n, v)),
            _ => skipped = skipped.saturating_add(1),
        }
    }
    (out, skipped)
}

/// What one helper run gave: exit code (`None` on timeout), wall time, environment variables left out.
struct HelperRun {
    code: Option<u32>,
    wall: Duration,
    env_skipped: usize,
}

/// Starts the helper for `c` and waits for it.
fn run_helper(c: &Config, out: &str) -> Result<HelperRun, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().ok_or("the executable path is not UTF-8")?;
    let exe = exe.strip_prefix("\\\\?\\").unwrap_or(exe).to_owned();
    let folder = exe
        .rsplit_once('\\')
        .map_or(String::new(), |(d, _)| d.to_owned());
    let record = helper_out(out, &c.id);
    let args = ["--wksta-helper", c.id.as_str(), "--out", record.as_str()];
    let (env, env_skipped) = if c.natural {
        unicode_environment(std::env::vars_os())
    } else {
        let env = crate::helper_environment(
            crate::variant("enabled-set").ok_or("no enabled-set variant")?,
            |n| std::env::var(n).ok(),
        )?;
        (env, 0)
    };
    let env_refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let policy = if c.natural {
        crate::Mitigations::ProcessDefault.policy()
    } else {
        crate::Mitigations::EnabledSet.policy()
    };
    let job = if c.job {
        Some(
            perfy_win::helper::Job::new(perfy_win::helper::JobLimits::helper(25))
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let start = Instant::now();
    let helper = perfy_win::helper::spawn_in(&exe, &args, &folder, &env_refs, job.as_ref(), policy)
        .map_err(|e| e.to_string())?;
    let limit = u32::try_from(HELPER_LIMIT.as_millis()).unwrap_or(u32::MAX);
    let code = helper.wait(limit).map_err(|e| e.to_string())?;
    if code.is_none() {
        let _ = helper.kill(1);
        let _ = helper.wait(5_000);
    }
    Ok(HelperRun {
        code,
        wall: start.elapsed(),
        env_skipped,
    })
}

/// Runs and records one configuration.
fn record_config(j: &mut Json, c: &Config, out: &str, run_start: Instant) {
    j.begin(None);
    config_json(j, c);
    j.int(
        "started_ms",
        i64::try_from(run_start.elapsed().as_millis()).unwrap_or(i64::MAX),
    );
    match run_helper(c, out) {
        Ok(run) => {
            match run.code {
                Some(code) => j.int("exit_code", i64::from(code)),
                None => j.str("exit_code", "timeout"),
            }
            j.int(
                "wall_ms",
                i64::try_from(run.wall.as_millis()).unwrap_or(i64::MAX),
            );
            if c.natural {
                j.int(
                    "environment_skipped",
                    i64::try_from(run.env_skipped).unwrap_or(i64::MAX),
                );
            }
            let path = helper_out(out, &c.id);
            match std::fs::read(&path) {
                Ok(bytes) if bytes.len() <= MAX_RECORD => match String::from_utf8(bytes) {
                    Ok(text) if is_json_object(&text) => {
                        j.raw("helper", &text);
                    }
                    _ => j.str(
                        "helper_error",
                        "the record is not one printable JSON object",
                    ),
                },
                Ok(_) => j.str("helper_error", "the record is too large"),
                Err(e) => j.str("helper_error", &format!("no record: {e}")),
            }
        }
        Err(e) => j.str("error", &e),
    }
    j.end();
}

fn coordinator(out: &str, configs: &[Config], with_sweep: bool) -> u8 {
    let run_start = Instant::now();
    let mut j = Json::default();
    j.begin(None);
    j.str("schema", "perfy-wksta-diag/1");
    j.str("probe_version", &perfy_model::build::version_text());
    let own = perfy_win::process::token_dump();
    j.begin(Some("coordinator"));
    // main() restricted the DLL search before dispatching here.
    j.str("dll_search", DllSearch::Restricted.name());
    probe_json(&mut j);
    j.end();
    j.begin_array("configurations");
    for c in configs {
        record_config(&mut j, c, out, run_start);
    }
    j.end_array();
    if with_sweep {
        j.begin_array("sweep");
        let privileges: Vec<String> = own
            .as_ref()
            .map(|t| t.privileges.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default();
        for c in sweep(&privileges) {
            if run_start.elapsed() > SWEEP_BUDGET {
                j.begin(None);
                config_json(&mut j, &c);
                j.str("skipped", "the sweep budget is spent");
                j.end();
                continue;
            }
            record_config(&mut j, &c, out, run_start);
        }
        j.end_array();
    }
    j.int(
        "total_ms",
        i64::try_from(run_start.elapsed().as_millis()).unwrap_or(i64::MAX),
    );
    j.end();
    match crate::write_new(out, &j.into_string()) {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("rm_probe: {e}");
            EXIT_FAILED
        }
    }
}

fn helper(c: &Config, out: &str) -> u8 {
    let mut j = Json::default();
    j.begin(None);
    j.str("schema", "perfy-wksta-helper/1");
    config_json(&mut j, c);
    // Item 414: the error mode `main()` left, which decides whether a DLL that cannot load (U4 next to a planted
    // file) returns its error or waits on a dialog.
    j.str(
        "error_mode",
        &format!("0x{:08X}", perfy_win::errormode::current()),
    );
    let dll_ready = dll_search_json(&mut j, c.dll);
    let mut privileges_ready = true;
    if let Some(extra) = &c.keep {
        let mut keep = vec![perfy_win::privilege::KEPT];
        keep.extend(extra.iter().map(String::as_str));
        match perfy_win::privilege::remove_all_except(&keep) {
            Ok(_) => j.str("privileges_removed", "ok"),
            Err(e) => {
                privileges_ready = false;
                j.str("privileges_removed", &e.to_string());
            }
        }
        j.begin_array("privileges_enabled");
        for p in extra {
            j.item_str(&match perfy_win::privilege::enable(p) {
                Ok(()) => format!("{p}: enabled"),
                Err(e) => format!("{p}: {e}"),
            });
        }
        j.end_array();
    }
    let skipped = calls_skipped(dll_ready, privileges_ready);
    match skipped {
        None => probe_json(&mut j),
        Some(reason) => j.str("calls", reason),
    }
    j.end();
    match crate::write_new(out, &j.into_string()) {
        // The record is written either way; a configuration that could not be set up is not a success.
        Ok(()) if skipped.is_none() => EXIT_OK,
        Ok(()) => EXIT_FAILED,
        Err(e) => {
            eprintln!("rm_probe: {e}");
            EXIT_FAILED
        }
    }
}

/// Why a helper skips the calls (M0b5C-F04): its DLL search or its token treatment could not be applied, so
/// the configuration its record names would not be the one measured.
pub fn calls_skipped(dll_ready: bool, privileges_ready: bool) -> Option<&'static str> {
    if !dll_ready {
        Some("skipped: the DLL search of the configuration could not be set")
    } else if !privileges_ready {
        Some("skipped: the privileges of the configuration could not be removed")
    } else {
        None
    }
}

/// Entry point for `--wksta-diag` (`helper` false) and `--wksta-helper` (`helper` true).
pub fn main(helper_mode: bool, args: &[String]) -> u8 {
    match parse(helper_mode, args) {
        Ok(Mode::Coordinator {
            out,
            configs,
            sweep,
        }) => coordinator(&out, &configs, sweep),
        Ok(Mode::Helper { config, out }) => helper(&config, &out),
        Err(e) => {
            eprintln!("rm_probe: {e}\n\n{}", crate::USAGE);
            EXIT_USAGE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn by_id(id: &str) -> Config {
        lookup(id).unwrap()
    }

    /// Each configuration changes one thing from its neighbour, so each answer isolates one cause: the
    /// token treatment (1/2, 3/4), the job (1/3, 2/4), one privilege (4/5), the account (1/7, 4/8), the way
    /// it is started (0/1), and the DLL search (Cn/Pn, C4/U4).
    #[test]
    fn the_configuration_table_isolates_one_cause_per_pair() {
        let ids: Vec<String> = table().into_iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            [
                "C0", "C1", "C2", "C3", "C4", "C5", "C7", "C8", "P0", "P1", "P2", "P3", "P4", "P5",
                "P7", "P8", "U4"
            ]
        );
        let differs = |a: &Config, b: &Config| {
            [
                a.keep != b.keep,
                a.job != b.job,
                a.natural != b.natural,
                a.account != b.account,
                a.dll != b.dll,
            ]
            .iter()
            .filter(|d| **d)
            .count()
        };
        for prefix in ["C", "P"] {
            for (a, b) in [
                ("0", "1"),
                ("1", "2"),
                ("3", "4"),
                ("1", "3"),
                ("2", "4"),
                ("4", "5"),
                ("1", "7"),
                ("4", "8"),
            ] {
                let (a, b) = (format!("{prefix}{a}"), format!("{prefix}{b}"));
                assert_eq!(differs(&by_id(&a), &by_id(&b)), 1, "{a} {b}");
            }
        }
        for n in ["0", "1", "2", "3", "4", "5", "7", "8"] {
            let (c, p) = (by_id(&format!("C{n}")), by_id(&format!("P{n}")));
            assert_eq!(differs(&c, &p), 1, "C{n} P{n}");
            assert_eq!(
                (c.dll, p.dll),
                (DllSearch::Restricted, DllSearch::Preloaded)
            );
        }
        assert_eq!(differs(&by_id("C4"), &by_id("U4")), 1);
        assert_eq!(by_id("U4").dll, DllSearch::Default);
        let c4 = by_id("C4");
        assert_eq!(
            (c4.keep, c4.job, c4.natural, c4.dll),
            (Some(vec![]), true, false, DllSearch::Restricted),
            "the batch-2 helper"
        );
        assert_eq!(by_id("C5").keep, Some(vec![IMPERSONATE.to_owned()]));
        assert!(
            lookup("C6").is_none() && lookup("P6").is_none(),
            "6 is not defined"
        );
        for c in table() {
            let kept = c.keep.unwrap_or_default();
            assert!(kept.iter().all(|p| p == IMPERSONATE), "{kept:?}");
        }
    }

    #[test]
    fn sweep_configurations_keep_one_privilege_each_and_skip_change_notify() {
        let privileges = args(&[
            "SeTcbPrivilege",
            "SeChangeNotifyPrivilege",
            "SeImpersonatePrivilege",
            "Bogus",
        ]);
        let s = sweep(&privileges);
        let ids: Vec<&str> = s.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["K-SeTcbPrivilege", "K-SeImpersonatePrivilege"]);
        assert!(
            s.iter().all(|c| !c.job
                && !c.natural
                && c.account.is_none()
                && c.dll == DllSearch::Preloaded)
        );
        assert_eq!(s[0].keep, Some(vec!["SeTcbPrivilege".to_owned()]));
        assert_eq!(lookup("K-SeTcbPrivilege"), Some(s[0].clone()));
        for bad in [
            "K-",
            "K-Se Privilege",
            "K-SeX",
            "K-Privilege",
            "K-Se1Privilege",
        ] {
            assert!(lookup(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn arguments_are_validated() {
        let ok = parse(
            false,
            &args(&["C:\\R\\wksta.json", "--configs", "C1,C4", "--sweep"]),
        )
        .unwrap();
        let Mode::Coordinator {
            out,
            configs,
            sweep,
        } = ok
        else {
            panic!("coordinator")
        };
        assert_eq!(out, "C:\\R\\wksta.json");
        assert_eq!(configs.len(), 2);
        assert!(sweep);
        for bad in [
            &["C:\\R\\wksta.json"][..],
            &["C:\\R\\wksta.json", "--configs", "C1,C1"],
            &["C:\\R\\wksta.json", "--configs", "C6"],
            &["C:\\R\\wksta.json", "--configs", "K-SeTcbPrivilege"],
            &["C:\\R\\wksta.json", "--configs", ""],
            &["C:\\R\\wksta.txt", "--configs", "C1"],
            &["R\\wksta.json", "--configs", "C1"],
            &["C:\\R\\..\\wksta.json", "--configs", "C1"],
            &["C:\\R\\a b.json", "--configs", "C1"],
            &["C:\\R\\wksta.json", "--configs", "C1", "--sweep", "--sweep"],
            &[
                "C:\\R\\wksta.json",
                "--configs",
                "C1",
                "--out",
                "C:\\x.json",
            ],
            &[],
        ] {
            assert!(parse(false, &args(bad)).is_err(), "{bad:?}");
        }
        let h = parse(
            true,
            &args(&[
                "K-SeTcbPrivilege",
                "--out",
                "C:\\R\\w-K-SeTcbPrivilege.json",
            ]),
        )
        .unwrap();
        assert!(matches!(h, Mode::Helper { config, .. } if config.id == "K-SeTcbPrivilege"));
        assert!(parse(true, &args(&["C9", "--out", "C:\\R\\w.json"])).is_err());
        assert!(parse(true, &args(&["C1"])).is_err());
        assert!(parse(true, &args(&["C1", "--out", "C:\\R\\w.json", "--sweep"])).is_err());
        assert_eq!(
            helper_out("C:\\R\\wksta.json", "C4"),
            "C:\\R\\wksta-C4.json"
        );
        assert!(result_path(&helper_out(
            "C:\\R\\wksta.json",
            "K-SeTcbPrivilege"
        )));
    }

    fn dump(user: &str, integrity: &str) -> perfy_win::process::TokenDump {
        perfy_win::process::TokenDump {
            user: user.to_owned(),
            groups: vec![
                ("S-1-5-32-544".to_owned(), 0x10),
                ("S-1-5-11".to_owned(), 0x7),
                ("S-1-5-21-1-2-3-1001".to_owned(), 0x7),
                ("S-1-5-6".to_owned(), 0x0),
            ],
            privileges: vec![
                ("SeChangeNotifyPrivilege".to_owned(), 0x3),
                ("SeShutdownPrivilege".to_owned(), 0x0),
            ],
            elevated: false,
            elevation_type: 3,
            integrity: Some(integrity.to_owned()),
            session_id: 1,
        }
    }

    /// The description names the account class and the well-known groups only: no SID of a person.
    #[test]
    fn token_descriptions_carry_no_personal_sid() {
        let d = describe(&dump("S-1-5-21-1-2-3-1001", "S-1-16-8192"));
        assert_eq!(d.account, "other");
        assert_eq!(d.integrity, "medium");
        assert_eq!(
            d.privileges,
            [
                "SeChangeNotifyPrivilege:enabled",
                "SeShutdownPrivilege:disabled"
            ]
        );
        assert_eq!(
            d.groups,
            [
                "Administrators:deny-only",
                "Authenticated Users:enabled",
                "SERVICE:disabled"
            ]
        );
        let mut j = Json::default();
        j.begin(None);
        token_json(&mut j, &Ok(d));
        j.end();
        assert!(!j.into_string().contains("S-1-5-21"), "no account SID");
        let s = describe(&dump("S-1-5-18", "S-1-16-16384"));
        assert_eq!((s.account, s.integrity.as_str()), ("system", "system"));
        assert_eq!(
            describe(&dump("S-1-5-19", "S-1-16-99")).integrity,
            "S-1-16-99"
        );
    }

    /// M0b5C-F06: a variable whose name or value is not valid Unicode (a lone surrogate) is left out and
    /// counted; nothing panics.
    #[test]
    fn non_unicode_variables_are_left_out_without_a_panic() {
        use std::os::windows::ffi::OsStringExt;
        let bad = std::ffi::OsString::from_wide(&[0x0041, 0xD800]);
        let ok = |s: &str| std::ffi::OsString::from(s);
        let (env, skipped) = unicode_environment([
            (ok("SystemRoot"), ok("C:\\Windows")),
            (bad.clone(), ok("x")),
            (ok("PERFY_T"), bad),
        ]);
        assert_eq!(env, [("SystemRoot".to_owned(), "C:\\Windows".to_owned())]);
        assert_eq!(skipped, 2);
    }

    /// M0b5C-F04: a helper calls only when its configuration was applied in full.
    #[test]
    fn calls_run_only_when_the_configuration_was_applied() {
        assert_eq!(calls_skipped(true, true), None);
        assert!(calls_skipped(false, true).is_some_and(|r| r.contains("DLL search")));
        assert!(calls_skipped(true, false).is_some_and(|r| r.contains("privileges")));
        assert!(calls_skipped(false, false).is_some());
    }

    /// M0b5C-F01: the source of a module is a folder class, never the path.
    #[test]
    fn module_sources_are_classified_by_folder() {
        let (win, exe) = (r"C:\Windows", r"C:\ProgramData\PerfyAdmin-x\bundle\payload");
        let source = |p: Option<&str>| module_source(p, "wkscli.dll", win, exe);
        assert_eq!(source(None), "not loaded");
        assert_eq!(source(Some(r"C:\WINDOWS\SYSTEM32\wkscli.dll")), "system32");
        assert_eq!(
            source(Some(
                r"\\?\C:\ProgramData\PerfyAdmin-x\bundle\payload\WKSCLI.DLL"
            )),
            "executable-folder"
        );
        assert_eq!(source(Some(r"C:\Windows\wkscli.dll")), "other");
        assert_eq!(
            module_source(Some(r"C:\x\wkscli.dll"), "wkscli.dll", win, ""),
            "other"
        );
    }

    #[test]
    fn helper_records_are_embedded_only_when_they_are_one_json_object() {
        assert!(is_json_object("{\"a\":[1,{\"b\":\"}]\\\"\"}]}"));
        for bad in [
            "",
            "[1]",
            "{\"a\":1}}",
            "{\"a\":1},{\"b\":2}",
            "{\"a\":\"open}",
            "{\"a\":[1}",
            "{\"a\":\"\u{e9}\"}",
            "{\"a\":1}\n",
        ] {
            assert!(!is_json_object(bad), "{bad:?}");
        }
    }

    /// The record shape: status, last error, version and duration per level; an error is a string.
    #[test]
    fn call_records_have_a_fixed_shape() {
        let mut j = Json::default();
        j.begin(None);
        call_json(
            &mut j,
            "level_100",
            &Ok(perfy_win::oscheck::WkstaCall {
                level: 100,
                status: 0,
                last_error: 0,
                version: Some((10, 0)),
                micros: 512,
            }),
        );
        call_json(
            &mut j,
            "level_102",
            &Ok(perfy_win::oscheck::WkstaCall {
                level: 102,
                status: 87,
                last_error: 87,
                version: None,
                micros: 40,
            }),
        );
        j.end();
        assert_eq!(
            j.into_string(),
            "{\"level_100\":{\"status\":0,\"last_error\":0,\"ver_major\":10,\"ver_minor\":0,\"micros\":512},\
             \"level_102\":{\"status\":87,\"last_error\":87,\"micros\":40}}"
        );
        let mut c = Json::default();
        c.begin(None);
        config_json(&mut c, &by_id("C5"));
        c.end();
        assert_eq!(
            c.into_string(),
            "{\"id\":\"C5\",\"token_treatment\":\"privileges removed\",\"kept\":[\"SeChangeNotifyPrivilege\",\"SeImpersonatePrivilege\"],\"job\":true,\"natural\":false,\"account\":\"system\",\"dll\":\"restricted\"}"
        );
    }
}
