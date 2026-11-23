//! The agent's NVML session (CP.1): open once through the verified loader, describe the GPUs and their supported
//! values, then read every value of every GPU per read.
//!
//! - Opening: the candidate paths of [`pins::candidates`] in order. A path that does not exist is skipped; the
//!   first file found is verified by signer and version range ([`pins::RANGE`], `perfy_win::vendor::verify_range`,
//!   refused in a SYSTEM, service or elevated process), loaded by full path while held, audited
//!   (`vendor::audit_modules` after loading and after `nvmlInit_v2`), then initialised. Any refusal names its
//!   `ReasonCode` (`SignatureInvalid`, `VersionNotAllowListed`, `UnsafeDirectoryAcl`, ...); no file at all is
//!   `NotPresent`, and so is an initialisation that reports no NVIDIA driver.
//! - GPUs: every NVML device (at most [`ffi::MAX_DEVICES`]), its name, PCI location, and the PnP instance id of the
//!   present PCI device at the same bus, device and function numbers (vendor 0x10DE): the entity key of the GPU,
//!   the same `gpu/<PnP instance id>` D3DKMT and the AMD path use. A device whose location matches no PCI device,
//!   or several, has no instance id and is not declared.
//! - Support: each [`Field`] is read once at open; a field that answers is supported, the others carry the NVML
//!   code (`NOT_SUPPORTED`, a missing export as `FUNCTION_NOT_FOUND`, ...).
//! - Reads: every supported field of every GPU, in SI units ([`crate::units::to_si`]); a field that fails at a read
//!   is left out. A device count that differs from the one at open fails the read, so the caller reopens.
//! - Read-only: no NVML call changes a device or driver setting.

use crate::codes;
use crate::ffi::{Call, Device, Nvml, PciInfo};
use crate::pins;
use crate::units::{Field, to_si};
use perfy_model::status::ReasonCode;
use perfy_win::pci::Location;
use perfy_win::pe::FileVersion;
use perfy_win::vendor::{self, Refusal, RefusalClass};

/// Why NVML does not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub reason: ReasonCode,
    pub detail: String,
    /// The module a module audit found outside the allowed places (R26-F02).
    pub foreign: Option<String>,
    /// The process modules when a module audit refused (the probe report lists them).
    pub modules: Vec<String>,
    /// False when reopening cannot help: the foreign module stayed loaded after NVML was unloaded ([`settle`]).
    pub retry: bool,
}

impl Unavailable {
    /// A refusal or failure that a later reopen may overcome.
    pub fn new(reason: ReasonCode, detail: String) -> Unavailable {
        Unavailable {
            reason,
            detail,
            foreign: None,
            modules: Vec::new(),
            retry: true,
        }
    }
}

/// The process's modules just before its first `nvml.dll` load attempt ([`attribution_base`], R26c-F03), set by
/// that attempt: no NVML code had run in the process when they were listed (T5-F05, N1r2b-I03).
static FIRST_BEFORE_LOAD: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// The module list [`settle`] judges a foreign module against, taken right before a `nvml.dll` load: the process's
/// modules just before its first load attempt, kept for every later load (R26c-F03). So a foreign module that an
/// earlier NVML session brought and left behind, which is in the process before a later load, still counts as
/// NVML's while it stays: NVML is not loaded and unloaded every retry for it. `listed`: the enumeration just before
/// this load. The first attempt fixes the base whether the load then succeeds or not (a load can fail after NVML
/// code ran, T5-F05). With no base fixed yet, a failed listing refuses the open as `Transient` before NVML is
/// loaded (N1r2b-I03): the source's normal retry then fixes a real base, instead of an empty one that would
/// attribute every foreign module to NVML for the whole session.
pub fn attribution_base(listed: Result<Vec<String>, String>) -> Result<Vec<String>, Unavailable> {
    base_at_load(&FIRST_BEFORE_LOAD, listed)
}

/// [`attribution_base`] with its cell.
fn base_at_load(
    first: &std::sync::OnceLock<Vec<String>>,
    listed: Result<Vec<String>, String>,
) -> Result<Vec<String>, Unavailable> {
    if let Some(base) = first.get() {
        return Ok(base.clone());
    }
    match listed {
        Ok(list) => Ok(first.get_or_init(|| list).clone()),
        Err(e) => Err(Unavailable::new(
            ReasonCode::Transient,
            redact_profile(&format!("module list unavailable before loading NVML: {e}")),
        )),
    }
}

/// After NVML was unloaded following a foreign-module refusal (R26-F02 interim guard, R26b-F02). `before_load` is
/// the process's module list just before its first `nvml.dll` load ([`attribution_base`]):
///
/// - the foreign module was already there: NVML did not bring it, the refusal is not attributed to NVML and the
///   source retries as usual (the module may leave, or another vendor's audit reports it);
/// - it came with NVML and is still in the process: a reopen would fail the same way, so the refusal is marked
///   `retry = false`; the agent then re-checks at each retry tick and opens NVML again once the module is gone;
/// - it came with NVML and left with it: retried as usual.
pub fn settle(mut u: Unavailable, before_load: &[String]) -> Unavailable {
    let Some(path) = u.foreign.clone() else {
        return u;
    };
    if before_load.iter().any(|m| m.eq_ignore_ascii_case(&path)) {
        u.detail = format!(
            "{}; the module was in the process before NVML was loaded",
            u.detail
        );
    } else if vendor::is_module_loaded(&path).unwrap_or(true) {
        u.retry = false;
        u.detail = format!(
            "{}; the module came with NVML and stays loaded after NVML was unloaded: NVML is not opened again \
             while it stays",
            u.detail
        );
    }
    u
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.reason, self.detail)
    }
}

/// The reason code of a loader refusal (the same mapping as the AMD runtimes).
pub fn reason_of(r: &Refusal) -> ReasonCode {
    match r.class() {
        RefusalClass::UnsafeDirectoryAcl => ReasonCode::UnsafeDirectoryAcl,
        RefusalClass::HashNotAllowListed => ReasonCode::HashNotAllowListed,
        RefusalClass::VersionNotAllowListed => ReasonCode::VersionNotAllowListed,
        RefusalClass::SignatureInvalid => ReasonCode::SignatureInvalid,
        RefusalClass::RuntimeMissing => ReasonCode::VendorRuntimeMissing,
        RefusalClass::Os => match r {
            Refusal::Os(e) if is_not_found(e) => ReasonCode::NotPresent,
            _ => ReasonCode::Transient,
        },
    }
}

/// `ERROR_FILE_NOT_FOUND` or `ERROR_PATH_NOT_FOUND`.
fn is_not_found(e: &perfy_win::error::Error) -> bool {
    e.code().is_some_and(|(_, c)| c == 2 || c == 3)
}

/// Replaces the user-profile prefix of `text` (ASCII case-insensitive) with `%USERPROFILE%` (AGENTS.md §8).
pub fn redact_profile(text: &str) -> String {
    let profile = std::env::var("USERPROFILE").unwrap_or_default();
    if profile.len() <= 3 {
        return text.to_owned();
    }
    let lower = text.to_ascii_lowercase();
    let needle = profile.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    while let Some(at) = lower.get(rest..).and_then(|l| l.find(&needle)) {
        let start = rest.saturating_add(at);
        out.push_str(text.get(rest..start).unwrap_or(""));
        out.push_str("%USERPROFILE%");
        rest = start.saturating_add(needle.len());
    }
    out.push_str(text.get(rest..).unwrap_or(""));
    out
}

fn refused(stage: &str, r: &Refusal) -> Unavailable {
    let mut u = Unavailable::new(reason_of(r), redact_profile(&format!("{stage}: {r}")));
    if let Refusal::ForeignModule { path } = r {
        u.foreign = Some(path.clone());
        u.modules = vendor::loaded_modules().unwrap_or_default();
    }
    u
}

/// The folders the session needs: System32 (from the OS), the 64-bit Program Files folder (from HKLM) and the
/// folder of the running executable (the module audit accepts its modules).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub system32: String,
    pub program_files: Option<String>,
    pub install_dir: String,
}

impl Options {
    /// The folders of this process.
    pub fn for_this_process() -> Result<Options, String> {
        let system32 = vendor::system32().map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let dir = exe
            .parent()
            .and_then(|p| p.to_str())
            .ok_or("the executable folder is not valid Unicode")?;
        Ok(Options {
            system32,
            program_files: pins::program_files(),
            install_dir: dir.strip_prefix("\\\\?\\").unwrap_or(dir).to_owned(),
        })
    }
}

/// A PCI location as NVML reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciAddress {
    pub domain: u32,
    pub bus: u32,
    pub device: u32,
    pub function: u32,
}

impl std::fmt::Display for PciAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:04x}:{:02x}:{:02x}.{:x}",
            self.domain, self.bus, self.device, self.function
        )
    }
}

/// Parses NVML's bus id `domain:bus:device.function` (hexadecimal; the domain has 4 or 8 digits).
pub fn parse_bus_id(text: &str) -> Option<PciAddress> {
    let (rest, function) = text.trim().rsplit_once('.')?;
    let mut parts = rest.split(':');
    let (domain, bus, device) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let hex = |s: &str, max: u32| {
        u32::from_str_radix(s, 16)
            .ok()
            .filter(|v| *v <= max && !s.is_empty())
    };
    Some(PciAddress {
        domain: hex(domain, u32::MAX)?,
        bus: hex(bus, 0xFF)?,
        device: hex(device, 0x1F)?,
        function: hex(function, 0x7)?,
    })
}

/// The PCI address of `info`: the bus id string, else the bus and device members with function 0.
pub fn address_of(info: &PciInfo) -> PciAddress {
    parse_bus_id(&crate::ffi::text(&info.bus_id)).unwrap_or(PciAddress {
        domain: info.domain,
        bus: info.bus,
        device: info.device,
        function: 0,
    })
}

/// NVIDIA's PCI vendor id.
pub const NVIDIA_VENDOR: u16 = 0x10DE;

/// The present NVIDIA PCI devices with their location (PnP instance ids upper case).
pub fn nvidia_pci_devices() -> Vec<(String, Location)> {
    let Ok(ids) = perfy_win::pci::device_ids("PCI") else {
        return Vec::new();
    };
    ids.into_iter()
        .filter(|id| perfy_win::pci::parse_ven_dev(id).is_some_and(|(v, _)| v == NVIDIA_VENDOR))
        .filter_map(|id| {
            let node = perfy_win::pci::locate(&id).ok()?;
            let location = perfy_win::pci::location(node).ok()??;
            Some((id.to_ascii_uppercase(), location))
        })
        .collect()
}

/// The PnP instance id of the one device of `devices` at `address` (bus, device, function); `None` when none or
/// several match (Windows does not give the PCI segment).
pub fn match_pnp(address: PciAddress, devices: &[(String, Location)]) -> Option<String> {
    let mut found = devices.iter().filter(|(_, l)| {
        l.bus == address.bus && l.device == address.device && l.function == address.function
    });
    let first = found.next()?;
    found.next().is_none().then(|| first.0.clone())
}

/// One NVIDIA GPU of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuFacts {
    /// NVML device index.
    pub index: u32,
    /// `nvmlDeviceGetName`, or the NVML code of the failure.
    pub name: Call<String>,
    /// PCI address and `pciDeviceId` (device id high, vendor id low), or the NVML code.
    pub pci: Call<(PciAddress, u32)>,
    /// The PnP instance id at the same PCI location (the entity key), if exactly one matched.
    pub pnp: Option<String>,
    /// Per field, in [`Field::ALL`] order: `Ok` when it answered at open, else the NVML code.
    pub support: Vec<(Field, Result<(), i32>)>,
}

impl GpuFacts {
    /// Whether `field` answered at open.
    pub fn supports(&self, field: Field) -> bool {
        self.support.iter().any(|(f, s)| *f == field && s.is_ok())
    }
}

/// One GPU of a read: its NVML index and its values in SI units (fields that failed at this read left out).
#[derive(Debug, Clone, PartialEq)]
pub struct GpuRead {
    pub index: u32,
    pub values: Vec<(Field, f64)>,
}

/// What one read asks for: per NVML device index, the fields to read (R26-F07: the agent asks only for the
/// declared, supported fields of the declared GPUs).
pub type Plan = Vec<(u32, Vec<Field>)>;

/// One read: the values per GPU, and how long the slowest PCIe throughput call took (NVML documents a 20 ms
/// counter window; whether the call waits for it is measured here, R26-F07).
#[derive(Debug, Clone, PartialEq)]
pub struct Reads {
    pub gpus: Vec<GpuRead>,
    pub pcie_call: Option<std::time::Duration>,
}

/// The raw value of `field` of `device` (NVML units, as u64).
pub fn read_raw(nvml: &Nvml, device: Device<'_>, field: Field) -> Call<u64> {
    let u = u64::from;
    match field {
        Field::Temperature => nvml.temperature(device).map(u),
        Field::Power => nvml.power(device).map(u),
        Field::Energy => nvml.energy(device),
        Field::GraphicsClock => nvml.graphics_clock(device).map(u),
        Field::MemoryClock => nvml.memory_clock(device).map(u),
        Field::FanDuty => nvml.fan_percent(device).map(u),
        Field::MemoryUsed => nvml.memory(device).map(|m| m.used),
        Field::MemoryTotal => nvml.memory(device).map(|m| m.total),
        Field::GpuUtilization => nvml.utilization(device).map(|x| u(x.gpu)),
        Field::MemoryUtilization => nvml.utilization(device).map(|x| u(x.memory)),
        Field::PerformanceState => nvml
            .pstate(device)
            .map(|p| u64::try_from(p).unwrap_or(u64::MAX)),
        Field::ClockEventReasons => nvml.clock_events(device),
        Field::PcieGeneration => nvml.pcie_generation(device).map(u),
        Field::PcieWidth => nvml.pcie_width(device).map(u),
        Field::PcieTx => nvml.pcie_tx(device).map(u),
        Field::PcieRx => nvml.pcie_rx(device).map(u),
        Field::PcieGenerationMax => nvml.pcie_generation_max(device).map(u),
        Field::PcieWidthMax => nvml.pcie_width_max(device).map(u),
    }
}

/// An open NVML session.
pub struct Monitor {
    nvml: Nvml,
    /// The file version accepted by the range (`None` for the tests' fake, which has none).
    version: Option<FileVersion>,
    /// The device count at open.
    count: u32,
    /// The verified path, for the module audits.
    path: String,
    install_dir: String,
    /// The process modules after `nvmlInit_v2` (the audit's list; the probe report shows them).
    modules: Vec<String>,
    /// The process modules just before its first `nvml.dll` load ([`attribution_base`]; [`settle`] after a
    /// periodic audit).
    before_load: Vec<String>,
}

impl Monitor {
    /// Finds, verifies, loads and initialises `nvml.dll` (module documentation).
    pub fn open(opts: &Options) -> Result<Monitor, Unavailable> {
        let candidates = pins::candidates(&opts.system32, opts.program_files.as_deref());
        for (path, links) in &candidates {
            let verified = vendor::verify_range(path, &pins::RANGE, *links, vendor::unix_now());
            let (held, version) = match verified {
                Ok(v) => v,
                Err(Refusal::Os(e)) if is_not_found(&e) => continue,
                Err(r) => return Err(refused(&format!("verify {path}"), &r)),
            };
            // What was in the process before its first NVML load: a foreign module found later is attributed to
            // NVML only if it is not in this list (R26b-F02, R26c-F03).
            let before_load =
                attribution_base(vendor::loaded_modules().map_err(|r| r.to_string()))?;
            let module = held.load().map_err(|r| refused("load", &r))?;
            if let Err(r) = vendor::audit_modules(&opts.install_dir, &[path.as_str()]) {
                let u = refused("module audit after load", &r);
                drop(module);
                return Err(settle(u, &before_load));
            }
            let mut monitor = Self::start(module, Some(version), path, &opts.install_dir)?;
            match vendor::audit_modules(&opts.install_dir, &[path.as_str()]) {
                Ok(modules) => monitor.modules = modules,
                Err(r) => {
                    let u = refused("module audit after nvmlInit", &r);
                    drop(monitor);
                    return Err(settle(u, &before_load));
                }
            }
            monitor.before_load = before_load;
            return Ok(monitor);
        }
        Err(Unavailable::new(
            ReasonCode::NotPresent,
            redact_profile(&format!(
                "{} not found ({})",
                pins::NVML_DLL,
                candidates
                    .iter()
                    .map(|(p, _)| p.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        ))
    }

    /// Starts NVML from a loaded module.
    fn start(
        module: vendor::VendorModule,
        version: Option<FileVersion>,
        path: &str,
        install_dir: &str,
    ) -> Result<Monitor, Unavailable> {
        let nvml = Nvml::start(module).map_err(|e| {
            let reason = match &e {
                crate::ffi::StartError::MissingExport(_) => ReasonCode::NotSupported,
                crate::ffi::StartError::Init(code) => codes::reason(*code),
            };
            Unavailable::new(reason, e.to_string())
        })?;
        let count = nvml.count().map_err(|code| {
            Unavailable::new(
                codes::reason(code),
                format!("nvmlDeviceGetCount failed with {}", codes::text(code)),
            )
        })?;
        Ok(Monitor {
            nvml,
            version,
            count,
            path: path.to_owned(),
            install_dir: install_dir.to_owned(),
            modules: Vec::new(),
            before_load: Vec::new(),
        })
    }

    /// Opens the tests' fake NVML (`perfy_win::vendor::load_test_dll`: no verification, test builds only).
    #[cfg(test)]
    pub fn open_test(path: &str) -> Result<Monitor, Unavailable> {
        let module = vendor::load_test_dll(path).map_err(|r| refused("load", &r))?;
        let mut monitor = Self::start(module, None, path, "")?;
        monitor.modules = vendor::loaded_modules().unwrap_or_default();
        Ok(monitor)
    }

    /// The process modules after `nvmlInit_v2`.
    pub fn modules(&self) -> &[String] {
        &self.modules
    }

    /// The process modules just before its first `nvml.dll` load (for [`settle`] after a periodic audit).
    pub fn before_load(&self) -> &[String] {
        &self.before_load
    }

    /// The process-wide module audit while the session is open (threat-model §9.4 step 7): the agent runs it
    /// periodically, since vendor code can load modules after the audits at open.
    pub fn audit(&self) -> Result<(), Unavailable> {
        vendor::audit_modules(&self.install_dir, &[self.path.as_str()])
            .map(|_| ())
            .map_err(|r| refused("module audit", &r))
    }

    /// The library itself.
    pub fn nvml(&self) -> &Nvml {
        &self.nvml
    }

    /// The accepted file version (`None` for the tests' fake).
    pub fn version(&self) -> Option<FileVersion> {
        self.version
    }

    /// The device count at open.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// The GPUs and their support maps, matched to the present NVIDIA PCI devices.
    pub fn gpus(&self) -> Vec<GpuFacts> {
        self.gpus_with(&nvidia_pci_devices())
    }

    /// The GPUs matched against `devices` (instance id and location of each candidate PCI device).
    pub fn gpus_with(&self, devices: &[(String, Location)]) -> Vec<GpuFacts> {
        (0..self.count)
            .map(|index| {
                let device = self.nvml.device(index);
                let (name, pci, support) = match device {
                    Ok(d) => (
                        self.nvml.name(d),
                        self.nvml
                            .pci(d)
                            .map(|info| (address_of(&info), info.pci_device_id)),
                        Field::ALL
                            .iter()
                            .map(|&f| (f, read_raw(&self.nvml, d, f).map(|_| ())))
                            .collect(),
                    ),
                    Err(code) => (
                        Err(code),
                        Err(code),
                        Field::ALL.iter().map(|&f| (f, Err(code))).collect(),
                    ),
                };
                let pnp = pci.as_ref().ok().and_then(|(a, _)| match_pnp(*a, devices));
                GpuFacts {
                    index,
                    name,
                    pci,
                    pnp,
                    support,
                }
            })
            .collect()
    }

    /// Every field of every device (the probe, the tests).
    pub fn plan_all(&self) -> Plan {
        (0..self.count).map(|i| (i, Field::ALL.to_vec())).collect()
    }

    /// One read of `plan` (module documentation): only the devices and fields it names. `Err` with the NVML code
    /// when the device count fails or differs from the one at open.
    pub fn sample(&self, plan: &[(u32, Vec<Field>)]) -> Result<Reads, i32> {
        let count = self.nvml.count()?;
        if count != self.count {
            return Err(codes::NOT_FOUND);
        }
        let mut pcie_call: Option<std::time::Duration> = None;
        let mut gpus = Vec::with_capacity(plan.len());
        for (index, fields) in plan {
            if *index >= count {
                continue;
            }
            let Ok(device) = self.nvml.device(*index) else {
                continue;
            };
            let mut values = Vec::with_capacity(fields.len());
            for &f in fields {
                let started = std::time::Instant::now();
                let raw = read_raw(&self.nvml, device, f);
                if matches!(f, Field::PcieTx | Field::PcieRx) {
                    let took = started.elapsed();
                    pcie_call = Some(pcie_call.map_or(took, |p| p.max(took)));
                }
                if let Some(v) = raw.ok().and_then(|raw| to_si(f, raw)) {
                    values.push((f, v));
                }
            }
            gpus.push(GpuRead {
                index: *index,
                values,
            });
        }
        Ok(Reads { gpus, pcie_call })
    }
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
mod tests;
