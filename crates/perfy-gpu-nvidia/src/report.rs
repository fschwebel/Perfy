//! The read-only NVML probe report (CP.1 item 5, `perfy-agent --probe-nvml <file>`): what a first run on real NVIDIA
//! hardware (the M4 cloud session, a tester) needs to confirm or correct the CP.1 assumptions, in one JSON file.
//!
//! - It opens NVML through the production path ([`Monitor::open`]: full path, signer and version range, module
//!   audits), reads every [`Field`] of every GPU once, and records each value (raw and SI) or the NVML code.
//! - A refusal is recorded with its reason and detail (the file version found, the signer, a foreign module), so a
//!   wrong range or signer spelling shows up in the report instead of silently disabling NVIDIA support.
//! - The process modules after `nvmlInit_v2` (or when a module audit refused) are listed by folder and name, so the
//!   first run shows which modules NVML brings in (R26-F02); each field carries the duration of its call in µs, so
//!   the cost of the PCIe throughput call is measured (R26-F07).
//! - Redacted (AGENTS.md §8): no serial number, UUID or board part number is read at all (`nvmlDeviceGetSerial`,
//!   `nvmlDeviceGetUUID` are not declared); the PnP instance id is cut to its hardware part (`PCI\VEN_..&DEV_..
//!   &SUBSYS_..&REV_..`), the user-profile prefix of any path becomes `%USERPROFILE%`. Output is ASCII JSON.

use crate::codes;
use crate::ffi::SYMBOLS;
use crate::monitor::{GpuFacts, Monitor, Options, read_raw, redact_profile};
use crate::units::{Field, clock_event_names, to_si};
use std::fmt::Write as _;

/// The report's format name.
pub const SCHEMA: &str = "perfy-nvml-probe/1";

/// `text` as a JSON string (ASCII only: every other character and every control character escaped).
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

/// A number in the invariant format (`null` when not finite).
fn number(v: f64) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "null".to_owned()
    }
}

/// The hardware part of a PnP instance id (`PCI\VEN_10DE&DEV_2786&SUBSYS_...&REV_A1`): the instance part after
/// the second backslash is left out (it is specific to the machine's bus topology).
pub fn hardware_id(pnp: &str) -> &str {
    match pnp.match_indices('\\').nth(1) {
        Some((at, _)) => pnp.get(..at).unwrap_or(pnp),
        None => pnp,
    }
}

/// The process modules as `{"folder":..,"name":..}` objects, the profile prefix redacted.
pub fn modules_json(modules: &[String]) -> String {
    let items: Vec<String> = modules
        .iter()
        .map(|m| {
            let (folder, name) = m.rsplit_once('\\').unwrap_or(("", m.as_str()));
            format!(
                "{{\"folder\":{},\"name\":{}}}",
                quote(&redact_profile(folder)),
                quote(name)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn field_json(facts: &GpuFacts, monitor: &Monitor, field: Field) -> String {
    let device = monitor.nvml().device(facts.index);
    let started = std::time::Instant::now();
    let raw = device.and_then(|d| read_raw(monitor.nvml(), d, field));
    let us = started.elapsed().as_micros();
    match raw {
        Ok(raw) => {
            let si = to_si(field, raw).map_or_else(|| "null".to_owned(), number);
            let mut s = format!("{{\"raw\":{raw},\"si\":{si},\"call_us\":{us}");
            if field == Field::ClockEventReasons {
                let names: Vec<String> = clock_event_names(raw).iter().map(|n| quote(n)).collect();
                let _ = write!(s, ",\"names\":[{}]", names.join(","));
            }
            s.push('}');
            s
        }
        Err(code) => format!(
            "{{\"error\":{},\"reason\":{},\"call_us\":{us}}}",
            quote(&codes::text(code)),
            quote(&format!("{:?}", codes::reason(code)))
        ),
    }
}

fn gpu_json(facts: &GpuFacts, monitor: &Monitor) -> String {
    let mut s = format!("{{\"index\":{}", facts.index);
    match &facts.name {
        Ok(n) => {
            let _ = write!(s, ",\"name\":{}", quote(n));
        }
        Err(code) => {
            let _ = write!(s, ",\"name_error\":{}", quote(&codes::text(*code)));
        }
    }
    match &facts.pci {
        Ok((address, id)) => {
            let _ = write!(
                s,
                ",\"pci_bus\":{},\"pci_device_id\":\"0x{id:08X}\"",
                quote(&address.to_string())
            );
        }
        Err(code) => {
            let _ = write!(s, ",\"pci_error\":{}", quote(&codes::text(*code)));
        }
    }
    let hw = facts.pnp.as_deref().map(hardware_id);
    let _ = write!(
        s,
        ",\"matched_pci_device\":{},\"hardware_id\":{}",
        facts.pnp.is_some(),
        hw.map_or_else(|| "null".to_owned(), quote)
    );
    s.push_str(",\"fields\":{");
    let fields: Vec<String> = Field::ALL
        .iter()
        .map(|&f| format!("{}:{}", quote(f.name()), field_json(facts, monitor, f)))
        .collect();
    s.push_str(&fields.join(","));
    s.push_str("}}");
    s
}

/// The report of `monitor` (an open session) for `gpus`.
pub fn of_session(monitor: &Monitor, gpus: &[GpuFacts], perfy_version: &str) -> String {
    let nvml = monitor.nvml();
    let text = |r: Result<String, i32>| match r {
        Ok(t) => quote(&t),
        Err(code) => format!("{{\"error\":{}}}", quote(&codes::text(code))),
    };
    let resolved: Vec<String> = SYMBOLS
        .iter()
        .zip(nvml.resolved())
        .map(|((role, _), found)| {
            format!(
                "{}:{}",
                quote(role),
                found.map_or_else(|| "null".to_owned(), quote)
            )
        })
        .collect();
    let gpus: Vec<String> = gpus.iter().map(|g| gpu_json(g, monitor)).collect();
    format!(
        "{{\"schema\":{},\"perfy\":{},\"opened\":true,\"library\":{{\"path\":{},\"file_version\":{},\
         \"driver_version\":{},\"nvml_version\":{},\"symbols\":{{{}}}}},\"device_count\":{},\"gpus\":[{}],\
         \"modules_after_init\":{}}}\n",
        quote(SCHEMA),
        quote(perfy_version),
        quote(&redact_profile(nvml.path())),
        monitor
            .version()
            .map_or_else(|| "null".to_owned(), |v| quote(&v.to_string())),
        text(nvml.driver_version()),
        text(nvml.nvml_version()),
        resolved.join(","),
        monitor.count(),
        gpus.join(","),
        modules_json(monitor.modules())
    )
}

/// The report of a session that did not open.
pub fn of_refusal(u: &crate::monitor::Unavailable, perfy_version: &str) -> String {
    format!(
        "{{\"schema\":{},\"perfy\":{},\"opened\":false,\"reason\":{},\"detail\":{},\"retry\":{},\
         \"modules_at_refusal\":{}}}\n",
        quote(SCHEMA),
        quote(perfy_version),
        quote(&format!("{:?}", u.reason)),
        quote(&redact_profile(&u.detail)),
        u.retry,
        modules_json(&u.modules)
    )
}

/// Opens NVML through the production loader with `opts`, reads everything once and returns the report.
pub fn probe(opts: &Options, perfy_version: &str) -> String {
    match Monitor::open(opts) {
        Ok(monitor) => of_session(&monitor, &monitor.gpus(), perfy_version),
        Err(u) => of_refusal(&u, perfy_version),
    }
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
