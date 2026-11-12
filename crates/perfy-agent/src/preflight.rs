//! `perfy-agent --preflight <new file>` (item 166): a read-only report, run from the extracted package before
//! installing, of what Perfy's privileged parts will refuse on this machine. On the first install on a machine the
//! developer does not own (Windows Server 2025, 2026-11-08), the service refused to start 21 times because its image
//! check found `C:\` writable by Users (DEC-187), and the rollback deleted Perfy's log folder; this report shows such
//! a refusal before anything is installed.
//!
//! - Windows: the build number (`RtlGetVersion`) and the product type (workstation or server).
//! - Token: elevated or not, the account class (never the SID) and whether the vendor loader would accept NVIDIA and
//!   AMD libraries by signer (`perfy_win::vendor::signer_path_allowed`), with the reason when it would not.
//! - Folders: Perfy's own verdict under its admin-only folder rule (`perfy_win::vendor::open_folder` and
//!   `check_folder`, which apply the volume-root and `%ProgramData%` places) for each folder a privileged part
//!   walks, with the checks it feeds ([`Check`]): the ancestors of the fixed service image
//!   `C:\Program Files\Perfy\perfy-collector.exe` (the collector's `startcheck::image`, without the install folder
//!   the installer creates), the parent of the fixed data tree `C:\ProgramData\Perfy` (the collector's
//!   `programdata::verify` checks that tree's own descriptors, which exist only after the install), and the
//!   ancestors of the vendor libraries the agent loads: System32, the Windows folder and their volume root, the
//!   64-bit Program Files folder HKLM names (NVIDIA's NVSMI folder lies below it) and `%ProgramData%` as the loader
//!   places it (`<Windows drive>:\ProgramData`, the staged modules' folder). The environment is never read for
//!   these paths.
//! - Libraries: whether `nvml.dll` (System32, then NVSMI) and the ADLX and ADL runtimes exist (attributes only,
//!   nothing is opened for reading or loaded).
//! - `ok`: true when every folder verdict passes.
//!
//! Each check has its own error handling: an absent folder, an access-denied or an unreadable descriptor becomes
//! that entry's verdict (AGENTS.md §15). Nothing on the machine is changed. Redacted like the NVML report: no user
//! name or serial number is written, the user-profile prefix of any path becomes `%USERPROFILE%`, and an account SID
//! (`S-1-5-21-...`, `S-1-12-1-...`, also inside a folder verdict) becomes `<user account>` ([`redact_sids`]);
//! well-known SIDs stay. ASCII JSON.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use perfy_gpu_nvidia::monitor::redact_profile;
use perfy_gpu_nvidia::report::quote;
use perfy_win::vendor;

/// The report's format name.
pub const SCHEMA: &str = "perfy-preflight/1";

/// The service image, fixed (the collector's `startcheck::INSTALL_DIR` and `IMAGE_NAME`): the service runs from
/// nowhere else.
pub const SERVICE_IMAGE: &str = r"C:\Program Files\Perfy\perfy-collector.exe";
/// The service's data tree, fixed (the collector's `layout::PROGRAMDATA_ROOT`).
pub const DATA_ROOT: &str = r"C:\ProgramData\Perfy";

/// A start or load check that walks a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// The collector's image check: the image file and every ancestor folder are admin-only.
    ServiceImage,
    /// The folder the data tree is created in (the service checks the tree's own descriptors).
    DataFolder,
    /// The vendor library loader's ancestor check (agent: NVML, ADLX, ADL; broker: staged modules).
    VendorLoader,
}

impl Check {
    /// The name the report uses.
    pub fn name(self) -> &'static str {
        match self {
            Check::ServiceImage => "service image check",
            Check::DataFolder => "data folder check",
            Check::VendorLoader => "vendor library loader",
        }
    }
}

/// A folder to check and the checks it feeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub path: String,
    pub checks: Vec<Check>,
}

/// A folder and Perfy's verdict on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    pub checks: Vec<Check>,
    /// `Err` holds why the folder fails the admin-only rule or could not be checked.
    pub verdict: Result<(), String>,
}

/// A vendor library the agent may load, and whether it exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub vendor: &'static str,
    pub path: String,
    pub present: Result<bool, String>,
}

/// The token values the report needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Used for the account class and the signer rule only; never written.
    pub user_sid: String,
    pub elevated: bool,
}

/// The product type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    Workstation,
    /// A server or a domain controller.
    Server,
}

/// Everything the report shows, gathered by [`gather`] or injected by tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub build: Result<u32, String>,
    pub product: Result<Product, String>,
    pub token: Result<Token, String>,
    pub folders: Vec<Folder>,
    pub libraries: Vec<Library>,
    /// Layout findings that are not a folder verdict (a Program Files or Windows folder off `C:`).
    pub notes: Vec<String>,
}

impl Facts {
    /// True when every folder verdict passes.
    pub fn ok(&self) -> bool {
        !self.folders.is_empty() && self.folders.iter().all(|f| f.verdict.is_ok())
    }
}

fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\')
        .eq_ignore_ascii_case(b.trim_end_matches('\\'))
}

fn add(plan: &mut Vec<Planned>, path: &str, check: Check) {
    if let Some(p) = plan.iter_mut().find(|p| same_path(&p.path, path)) {
        if !p.checks.contains(&check) {
            p.checks.push(check);
        }
    } else {
        plan.push(Planned {
            path: path.to_owned(),
            checks: vec![check],
        });
    }
}

/// The ancestor folders of `path` (nearest first, ending with the volume root), as the loader walks them; empty
/// when `path` is not a plain drive path.
fn walked(path: &str) -> Vec<String> {
    vendor::ancestors(path).unwrap_or_default()
}

/// The folders to check, from `system32` (`GetSystemDirectoryW`) and `program_files` (HKLM `ProgramFilesDir`),
/// each once with every check it feeds, the volume roots first.
pub fn plan(system32: Option<&str>, program_files: Option<&str>) -> Vec<Planned> {
    let mut plan = Vec::new();
    // The service image check: the image's ancestors, without the install folder itself (created by the installer).
    for folder in walked(SERVICE_IMAGE).iter().skip(1) {
        add(&mut plan, folder, Check::ServiceImage);
    }
    // The folder the installer creates the data tree in.
    if let Some(parent) = walked(DATA_ROOT).first() {
        add(&mut plan, parent, Check::DataFolder);
    }
    if let Some(system32) = system32.map(|s| s.trim_end_matches('\\')) {
        for folder in walked(&format!("{system32}\\{}", perfy_gpu_nvidia::pins::NVML_DLL)) {
            add(&mut plan, &folder, Check::VendorLoader);
        }
        // `%ProgramData%` as the loader places it: on the Windows volume, never from the environment.
        if let Some(drive) = system32.get(..3).filter(|d| d.ends_with(":\\")) {
            add(
                &mut plan,
                &format!("{drive}ProgramData"),
                Check::VendorLoader,
            );
        }
    }
    if let Some(pf) = program_files
        .map(|p| p.trim().trim_end_matches('\\'))
        .filter(|p| !p.is_empty())
    {
        // NVSMI's own folders belong to the NVIDIA driver; Program Files and its volume root are Perfy's concern.
        let nvsmi = format!(
            "{pf}\\{}\\{}",
            perfy_gpu_nvidia::pins::NVSMI_DIR,
            perfy_gpu_nvidia::pins::NVML_DLL
        );
        for folder in walked(&nvsmi).iter().skip(2) {
            add(&mut plan, folder, Check::VendorLoader);
        }
    }
    plan.sort_by_key(|p| p.path.len() != 3);
    plan
}

/// The layout notes: a Program Files or Windows folder off `C:` (the service's paths are fixed on `C:`).
pub fn notes(system32: Option<&str>, program_files: Option<&str>) -> Vec<String> {
    let mut notes = Vec::new();
    match program_files.map(|p| p.trim().trim_end_matches('\\')) {
        None => notes.push(
            "the 64-bit Program Files folder could not be read from HKLM: NVIDIA's NVSMI folder is not a candidate"
                .to_owned(),
        ),
        Some(pf) if !same_path(pf, r"C:\Program Files") => notes.push(format!(
            "the 64-bit Program Files folder is {pf}; the service runs only as {SERVICE_IMAGE}"
        )),
        Some(_) => {}
    }
    match system32 {
        None => notes.push("the System32 folder could not be read".to_owned()),
        Some(s) if !s.get(..3).is_some_and(|d| d.eq_ignore_ascii_case(r"C:\")) => {
            notes.push(format!(
                "Windows is not on C: (System32 is {s}); the service's data tree is fixed at {DATA_ROOT}"
            ));
        }
        Some(_) => {}
    }
    notes
}

/// The admin-only verdict on one folder: opened without following a reparse point, then checked as the loader
/// checks an ancestor. Every failure is the verdict's text.
pub fn check_one(path: &str) -> Result<(), String> {
    let folder = vendor::open_folder(path).map_err(|e| format!("cannot be opened: {e}"))?;
    vendor::check_folder(&folder, path).map_err(|e| e.to_string())
}

/// Whether `path` exists (attributes only, not followed).
fn presence(path: &str) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// The libraries the agent may load: `nvml.dll` from System32 and NVSMI, the ADLX and ADL runtimes from System32.
pub fn libraries(
    system32: Option<&str>,
    program_files: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(system32) = system32 {
        for (path, _) in perfy_gpu_nvidia::pins::candidates(system32, program_files) {
            out.push(("NVIDIA", path));
        }
        for name in [perfy_gpu_amd::pins::ADLX_DLL, perfy_gpu_amd::pins::ADL_DLL] {
            out.push(("AMD", format!("{system32}\\{name}")));
        }
    }
    out
}

/// Reads everything on this machine, read-only.
pub fn gather() -> Facts {
    let system32 = vendor::system32().map_err(|e| e.to_string());
    let program_files = perfy_gpu_nvidia::pins::program_files();
    let s32 = system32.as_deref().ok();
    let pf = program_files.as_deref();
    let mut folders: Vec<Folder> = plan(s32, pf)
        .into_iter()
        .map(|p| Folder {
            verdict: check_one(&p.path),
            path: p.path,
            checks: p.checks,
        })
        .collect();
    if let Err(e) = &system32 {
        folders.push(Folder {
            path: "System32".to_owned(),
            checks: vec![Check::VendorLoader],
            verdict: Err(format!("the System32 folder could not be read: {e}")),
        });
    }
    Facts {
        build: perfy_win::nt::os_version()
            .map(|v| v.build)
            .map_err(|e| e.to_string()),
        product: perfy_win::oscheck::is_workstation()
            .map(|w| {
                if w {
                    Product::Workstation
                } else {
                    Product::Server
                }
            })
            .map_err(|e| e.to_string()),
        token: perfy_win::process::token_dump()
            .map(|t| Token {
                user_sid: t.user,
                elevated: t.elevated,
            })
            .map_err(|e| e.to_string()),
        folders,
        libraries: libraries(s32, pf)
            .into_iter()
            .map(|(vendor, path)| Library {
                vendor,
                present: presence(&path),
                path,
            })
            .collect(),
        notes: notes(s32, pf),
    }
}

/// The account SID prefixes (a machine or domain account, an Entra ID account): they identify a person or a machine,
/// so the report never writes them. Well-known SIDs (`S-1-5-32-545`, `S-1-5-11`, `S-1-5-18`, ...) stay: they
/// identify no one and make a verdict actionable.
const ACCOUNT_SID_PREFIXES: [&str; 2] = ["S-1-5-21-", "S-1-12-1-"];
/// What an account SID becomes in the report.
pub const ACCOUNT_SID_TEXT: &str = "<user account>";

/// `text` with every account SID ([`ACCOUNT_SID_PREFIXES`] and its sub-authorities) replaced by
/// [`ACCOUNT_SID_TEXT`] (ASCII case-insensitive; the folder verdicts name owners and writers by SID).
pub fn redact_sids(text: &str) -> String {
    let upper = text.to_ascii_uppercase();
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    loop {
        let found = ACCOUNT_SID_PREFIXES
            .iter()
            .filter_map(|p| {
                upper
                    .get(rest..)
                    .and_then(|u| u.find(p))
                    .map(|at| (at, p.len()))
            })
            .min();
        let Some((at, prefix)) = found else { break };
        let start = rest.saturating_add(at);
        let tail = text.get(start.saturating_add(prefix)..).unwrap_or("");
        let digits = tail
            .find(|c: char| !(c.is_ascii_digit() || c == '-'))
            .unwrap_or(tail.len());
        out.push_str(text.get(rest..start).unwrap_or(""));
        out.push_str(ACCOUNT_SID_TEXT);
        rest = start.saturating_add(prefix).saturating_add(digits);
    }
    out.push_str(text.get(rest..).unwrap_or(""));
    out
}

/// Every text of the report: profile paths and account SIDs redacted.
fn redact(text: &str) -> String {
    redact_sids(&redact_profile(text))
}

/// The account class of a token user SID (the SID itself is never written).
pub fn account(sid: &str) -> &'static str {
    match sid {
        "S-1-5-18" => "SYSTEM",
        "S-1-5-19" => "LocalService",
        "S-1-5-20" => "NetworkService",
        s if s.starts_with("S-1-5-80-") => "service",
        s if s.starts_with("S-1-5-21-") || s.starts_with("S-1-12-1-") => "user",
        _ => "other",
    }
}

fn token_json(token: &Result<Token, String>) -> String {
    let t = match token {
        Ok(t) => t,
        Err(e) => return format!("{{\"error\":{}}}", quote(&redact(e))),
    };
    let allowed = vendor::signer_path_allowed(&t.user_sid, t.elevated);
    let why = if allowed {
        "null".to_owned()
    } else if t.elevated {
        quote(
            "an elevated process accepts vendor libraries by hash pin only (the installed agent runs \
             non-elevated at sign-in and is not affected)",
        )
    } else {
        quote(
            "a SYSTEM, service or other non-user account accepts vendor libraries by hash pin only",
        )
    };
    format!(
        "{{\"elevated\":{},\"account\":{},\"vendor_signer_path\":{allowed},\"why\":{why}}}",
        t.elevated,
        quote(account(&t.user_sid))
    )
}

fn folder_json(f: &Folder) -> String {
    let checks: Vec<String> = f.checks.iter().map(|c| quote(c.name())).collect();
    let verdict = match &f.verdict {
        Ok(()) => "\"verdict\":\"pass\"".to_owned(),
        Err(why) => format!("\"verdict\":\"fail\",\"detail\":{}", quote(&redact(why))),
    };
    format!(
        "{{\"path\":{},\"checks\":[{}],{verdict}}}",
        quote(&redact(&f.path)),
        checks.join(",")
    )
}

fn library_json(l: &Library) -> String {
    let present = match &l.present {
        Ok(p) => format!("\"present\":{p}"),
        Err(e) => format!("\"present\":null,\"error\":{}", quote(&redact(e))),
    };
    format!(
        "{{\"vendor\":{},\"path\":{},{present}}}",
        quote(l.vendor),
        quote(&redact(&l.path))
    )
}

/// The report of `facts`, one line of ASCII JSON.
pub fn render(facts: &Facts, perfy_version: &str) -> String {
    let build = match &facts.build {
        Ok(b) => b.to_string(),
        Err(e) => format!("{{\"error\":{}}}", quote(&redact(e))),
    };
    let product = match &facts.product {
        Ok(Product::Workstation) => quote("workstation"),
        Ok(Product::Server) => quote("server"),
        Err(e) => format!("{{\"error\":{}}}", quote(&redact(e))),
    };
    let folders: Vec<String> = facts.folders.iter().map(folder_json).collect();
    let libraries: Vec<String> = facts.libraries.iter().map(library_json).collect();
    let notes: Vec<String> = facts.notes.iter().map(|n| quote(&redact(n))).collect();
    format!(
        "{{\"schema\":{},\"perfy\":{},\"ok\":{},\"windows\":{{\"build\":{build},\"product_type\":{product}}},\
         \"token\":{},\"folders\":[{}],\"libraries\":[{}],\"notes\":[{}]}}\n",
        quote(SCHEMA),
        quote(perfy_version),
        facts.ok(),
        token_json(&facts.token),
        folders.join(","),
        libraries.join(","),
        notes.join(",")
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "preflight_tests.rs"]
mod tests;
