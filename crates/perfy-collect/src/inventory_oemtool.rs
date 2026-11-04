//! OEM update tools of the inventory (docs/design/sensors.md section 12; advice D10, docs/design/advisor.md):
//! whether the Dell, HP and Lenovo tools that deliver BIOS and driver updates are installed, and the file
//! version of each tool's main executable.
//!
//! Installed applications are never enumerated. Each tool is looked for at the fixed paths its vendor
//! documents, under the two Program Files folders that the registry names (`ProgramFilesDir` and
//! `ProgramFilesDir (x86)`); Lenovo Vantage is a Store application, whose per-user package queries do not
//! answer for the service account, so its Lenovo Vantage Service is asked for by its one service name. Only
//! the tools of the system's own maker are looked for ([`OemVendor`] of `system.manufacturer`): a machine of
//! any other maker gets no `oemtool.*` key, and nothing is looked for there.
//!
//! | Key | Executable, under either Program Files folder (vendor documentation) |
//! |---|---|
//! | `oemtool.dell.dcu` | `Dell\CommandUpdate\dcu-cli.exe` (Dell Command \| Update) |
//! | `oemtool.hp.hpsa` | `HP\HP Support Framework\HPSF.exe`, `Hewlett-Packard\HP Support Framework\HPSF.exe` (HP Support Assistant) |
//! | `oemtool.lenovo.su` | `Lenovo\System Update\tvsu.exe` (Lenovo System Update) |
//! | `oemtool.lenovo.vantage` | the image of the service `VantageService` (Lenovo Vantage Service) |
//!
//! A value is the executable's file version (`5.7.1.0`), `present` when the file exists without a readable
//! version resource or not read (R14-F01), or `absent`. A tool whose file read did not happen (an earlier read
//! still waiting, no read thread, a timeout, an open error that does not show a file there) gets no key: the
//! reason is in `oemtool.error`, as for a source that could not be read (BC-2840). HP Image Assistant runs from the
//! folder it is extracted to and has no fixed path, so it is not looked for.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::{Facts, FileRead, NotRead};
use perfy_model::inventory::OemVendor;
use perfy_win::pe::{self, FileVersion};
use perfy_win::reg;
use perfy_win::scm::{self, ServiceConfig};
use std::path::{Path, PathBuf};

/// One tool looked for by path: its inventory key and its executable's paths relative to a Program Files
/// folder, in the vendor's documented forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    pub vendor: OemVendor,
    pub key: &'static str,
    pub files: &'static [&'static str],
}

/// The tools looked for by path.
pub const TOOLS: [Tool; 3] = [
    Tool {
        vendor: OemVendor::Dell,
        key: "oemtool.dell.dcu",
        files: &[r"Dell\CommandUpdate\dcu-cli.exe"],
    },
    Tool {
        vendor: OemVendor::Hp,
        key: "oemtool.hp.hpsa",
        files: &[
            r"HP\HP Support Framework\HPSF.exe",
            r"Hewlett-Packard\HP Support Framework\HPSF.exe",
        ],
    },
    Tool {
        vendor: OemVendor::Lenovo,
        key: "oemtool.lenovo.su",
        files: &[r"Lenovo\System Update\tvsu.exe"],
    },
];

/// The Lenovo Vantage Service (Lenovo CDRT documentation: `Restart-Service -Name VantageService`).
pub const VANTAGE_SERVICE: &str = "VantageService";
pub const VANTAGE_KEY: &str = "oemtool.lenovo.vantage";

/// The registry values naming the Program Files folders.
const CURRENT_VERSION_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion";
const PROGRAM_FILES_VALUES: [&str; 2] = ["ProgramFilesDir", "ProgramFilesDir (x86)"];

/// Largest executable whose version resource is read.
const MAX_IMAGE: usize = 64 << 20;

/// What a probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Absent,
    /// Nothing is known: the file's read did not happen (BC-2840).
    NotChecked(NotRead),
    /// The file exists; its version when the version resource could be read.
    Present(Option<FileVersion>),
}

impl Found {
    /// The inventory value: the version, `present` or `absent` (`not checked`, which is never stored: the tool
    /// then gets no key, [`tool_items`]).
    pub fn text(&self) -> String {
        match self {
            Found::Absent => "absent".to_owned(),
            Found::NotChecked(_) => "not checked".to_owned(),
            Found::Present(Some(v)) => v.to_string(),
            Found::Present(None) => "present".to_owned(),
        }
    }

    /// The better of two findings: a found file over the others, a readable version over none, the higher
    /// version; a file not checked over none found (one folder not checked leaves the tool unknown).
    fn max(self, other: Found) -> Found {
        match (self, other) {
            (Found::Present(a), Found::Present(b)) => Found::Present(a.max(b)),
            (p @ Found::Present(_), _) | (_, p @ Found::Present(_)) => p,
            (n @ Found::NotChecked(_), _) | (_, n @ Found::NotChecked(_)) => n,
            (Found::Absent, Found::Absent) => Found::Absent,
        }
    }
}

/// The file at `path`: `Absent` when nothing or a folder is there; its version is read through one bounded read
/// (`None` for a file larger than [`MAX_IMAGE`], without a version resource, or not read: a reparse point, a
/// second link, another final path, an open denied; R14-F01). `NotChecked` when the read did not happen: not
/// done within [`super::FILE_WAIT`], an earlier read still waiting, no read thread, or an open error that does
/// not show a file there (BC-2840).
pub fn probe_file(path: &Path) -> Found {
    match super::read_file_no_follow(&super::OEM_TOOL_READS, &path.to_string_lossy(), MAX_IMAGE) {
        FileRead::Absent | FileRead::NotAFile => Found::Absent,
        FileRead::Bytes(bytes) => Found::Present(pe::file_version(&bytes)),
        FileRead::TooLarge | FileRead::Refused(_) => Found::Present(None),
        FileRead::NotRead(why) => Found::NotChecked(why),
    }
}

/// The best finding of `tool` under every root (each root is a Program Files folder).
pub fn probe_tool(tool: &Tool, roots: &[PathBuf]) -> Found {
    roots
        .iter()
        .flat_map(|root| tool.files.iter().map(move |f| root.join(f)))
        .map(|p| probe_file(&p))
        .fold(Found::Absent, Found::max)
}

/// The items of the tools of `vendor` in [`TOOLS`] under `roots`. A tool not checked gets no key, and
/// `oemtool.error` names it with the reason, so that nothing reads it as installed or as absent (BC-2840).
pub fn tool_items(facts: &mut Facts, vendor: OemVendor, roots: &[PathBuf]) {
    let mut not_checked: Vec<String> = Vec::new();
    for tool in TOOLS.iter().filter(|t| t.vendor == vendor) {
        match probe_tool(tool, roots) {
            Found::NotChecked(why) => {
                not_checked.push(format!("{}: not checked, {}", tool.key, why.text()));
            }
            found => facts.put(tool.key, &found.text()),
        }
    }
    if !not_checked.is_empty() {
        facts.put("oemtool.error", &not_checked.join("; "));
    }
}

/// The executable of a service `ImagePath`: the quoted part when it starts with a quote, else the text up to
/// and including the first `.exe` (an unquoted path followed by arguments). `None` for anything else.
pub fn service_executable(image_path: &str) -> Option<String> {
    let p = image_path.trim();
    if let Some(rest) = p.strip_prefix('"') {
        let end = rest.find('"')?;
        let exe = rest.get(..end)?.trim();
        return (!exe.is_empty()).then(|| exe.to_owned());
    }
    let end = p
        .to_ascii_lowercase()
        .find(".exe")?
        .checked_add(".exe".len())?;
    p.get(..end).map(str::to_owned)
}

/// The Lenovo Vantage Service item: the version of the service's executable, `present` when it cannot be
/// read, or `absent` when the service does not exist.
pub fn vantage_items(
    facts: &mut Facts,
    service: Option<&ServiceConfig>,
    version: Option<FileVersion>,
) {
    let found = match service {
        Some(_) => Found::Present(version),
        None => Found::Absent,
    };
    facts.put(VANTAGE_KEY, &found.text());
}

/// The Program Files folders named by the registry, local drive paths only, without repeats.
fn program_files() -> Result<Vec<PathBuf>, String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for value in PROGRAM_FILES_VALUES {
        let dirs = reg::hklm_strings(CURRENT_VERSION_KEY, value).map_err(|e| e.to_string())?;
        for dir in dirs.into_iter().flatten() {
            let dir = dir.trim().to_owned();
            // The registry is external input: a network or relative path is never opened (BC-74).
            if dir.is_empty() || perfy_win::netpath::check(&dir).is_err() {
                continue;
            }
            if !roots
                .iter()
                .any(|r| r.as_os_str().eq_ignore_ascii_case(dir.as_str()))
            {
                roots.push(PathBuf::from(dir));
            }
        }
    }
    Ok(roots)
}

/// The OEM vendor of the `system.manufacturer` item already gathered.
pub fn vendor_of(facts: &Facts) -> Option<OemVendor> {
    facts
        .items()
        .iter()
        .find(|i| i.key == "system.manufacturer")
        .and_then(|i| OemVendor::of_manufacturer(&i.value))
}

/// The OEM tool items of this machine when it is a Dell, HP or Lenovo system (after [`super::platform::smbios`]),
/// or `oemtool.error` (Program Files folders unreadable, or a tool not checked) and `oemtool.service_error`
/// (service query failed).
pub fn oem_tools(facts: &mut Facts) {
    let Some(vendor) = vendor_of(facts) else {
        return;
    };
    match program_files() {
        Ok(roots) => tool_items(facts, vendor, &roots),
        Err(e) => facts.put("oemtool.error", &e),
    }
    if vendor != OemVendor::Lenovo {
        return;
    }
    match scm::query_service(VANTAGE_SERVICE) {
        Ok(service) => {
            let version = service
                .as_ref()
                .and_then(|s| service_executable(&s.image_path))
                .filter(|exe| perfy_win::netpath::check(exe).is_ok())
                .and_then(|exe| match probe_file(Path::new(&exe)) {
                    Found::Present(v) => v,
                    // The service exists whatever its image read says: `present` without a version.
                    Found::Absent | Found::NotChecked(_) => None,
                });
            vantage_items(facts, service.as_ref(), version);
        }
        Err(e) => facts.put("oemtool.service_error", &e.to_string()),
    }
}

#[cfg(test)]
#[path = "inventory_oemtool_tests.rs"]
mod tests;
