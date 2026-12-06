//! The slots of Know your PC (docs/design/ui.md section 3.10): the values a lesson quotes from this PC, read from
//! the inventory facts and the source states only (no stored history), formatted as the rest of the window writes
//! them (`ui::format`) and made display-safe (`perfy_model::sanitize`). A slot without a value removes the
//! paragraph, item or heading that holds it: no "unknown" text.
//!
//! Facts are external input (AGENTS.md section 15): every number is parsed with bounds, sums use checked
//! arithmetic, and a value that does not parse is absent.

use crate::ui::cpu_view;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::learn::cond::Machine;
use crate::ui::learn::text::{Piece, Slot, Text};
use perfy_model::sanitize;
use perfy_model::status::SourceStatus;
use std::collections::BTreeMap;

/// Longest value a slot writes, bytes (a list slot names up to 8 devices).
pub const MAX_VALUE: usize = 400;
/// Most instances of a device kind read (`gpu.N`, `display.N`, `memory.N`).
const MAX_INDEX: u32 = 64;
/// Largest core or logical-processor count of one group that is taken as a count.
const MAX_COUNT: u64 = 4096;

/// Whether `name` is a named slot ([`NAMES`] and the slots of `more::NAMES`).
pub fn known(name: &str) -> bool {
    NAMES.contains(&name) || more::NAMES.contains(&name)
}

/// The first named slots, in the order of docs/design/ui.md section 3.10.3.
pub const NAMES: [&str; 18] = [
    "cpu_name",
    "core_count",
    "thread_count",
    "ccd_count",
    "ccd_cores",
    "vcache_ccd",
    "vcache_l3",
    "other_ccd",
    "other_l3",
    "p_core_count",
    "e_core_count",
    "render_gpu",
    "render_gpu_vram",
    "render_gpu_vendor",
    "gpu_count",
    "display_refresh_max",
    "memory_total",
    "source_count",
];

/// `text` with its slots filled; `None` when a slot has no value.
pub fn fill(text: &Text, machine: &Machine<'_>, profile: &FormatProfile) -> Option<String> {
    fill_line(text, machine, profile).map(|l| l.text)
}

/// [`fill`], with where each filled value is in the text (DEC-174).
pub fn fill_line(
    text: &Text,
    machine: &Machine<'_>,
    profile: &FormatProfile,
) -> Option<super::Line> {
    let mut line = super::Line::default();
    for piece in &text.0 {
        match piece {
            Piece::Words(w) => line.text.push_str(w),
            Piece::Slot(s) => {
                let v = value(s, machine, profile)?;
                let start = line.text.len();
                line.text.push_str(&v);
                line.values.push(start..line.text.len());
            }
        }
    }
    Some(line)
}

/// The value of one slot, display-safe; `None` without one.
pub fn value(slot: &Slot, machine: &Machine<'_>, profile: &FormatProfile) -> Option<String> {
    let raw = match slot {
        Slot::Fact(key) => fact_value(machine, key, profile)?,
        Slot::Count(pattern) => {
            machine.facts?;
            machine.matching(pattern).len().to_string()
        }
        Slot::Named(name) => named(machine, name, profile)?,
    };
    let shown = sanitize::text(raw.trim(), MAX_VALUE);
    (!shown.is_empty()).then_some(shown)
}

/// `{fact:KEY}`: a `_bytes` fact in MiB or GiB, any other as written, its units kept with their numbers.
fn fact_value(machine: &Machine<'_>, key: &str, profile: &FormatProfile) -> Option<String> {
    let v = machine.fact(key)?;
    // Item 458 (j): the page file's setting in the words Components shows.
    if key == "pagefile.mode" {
        return Some(crate::ui::pages::sensors::pagefile_mode_words(v).to_owned());
    }
    if key.ends_with("_bytes") {
        return Some(bytes_text(profile, v.parse().ok()?));
    }
    Some(crate::ui::pages::sensors::units_kept(v))
}

/// A size in bytes as the window writes memory: GiB from 1 GiB, MiB from 1 MiB, KiB below; whole units without
/// decimals, otherwise one.
pub fn bytes_text(profile: &FormatProfile, bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;
    let (unit, symbol) = if bytes >= GIB {
        (GIB, "GiB")
    } else if bytes >= MIB {
        (MIB, "MiB")
    } else {
        (KIB, "KiB")
    };
    let decimals = if bytes.is_multiple_of(unit) || unit == KIB {
        0
    } else {
        1
    };
    with_unit(
        &profile.number(bytes as f64 / unit as f64, decimals),
        symbol,
    )
}

/// The core groups of the CPU facts (`cpu.pkgP.ccdC.<field>`), by (package, group): field to value.
fn groups<'a>(machine: &Machine<'a>) -> BTreeMap<(u16, u16), BTreeMap<&'a str, &'a str>> {
    let mut out: BTreeMap<(u16, u16), BTreeMap<&str, &str>> = BTreeMap::new();
    let Some(facts) = machine.facts else {
        return out;
    };
    for (key, value) in facts
        .range::<str, _>((
            std::ops::Bound::Included("cpu.pkg"),
            std::ops::Bound::Unbounded,
        ))
        .take_while(|(k, _)| k.starts_with("cpu.pkg"))
    {
        if let Some((package, group, field)) = cpu_view::group_key(key) {
            let value = value.trim();
            if !value.is_empty() {
                out.entry((package, group))
                    .or_default()
                    .insert(field, value);
            }
        }
    }
    out
}

/// A count fact of a group: a whole number up to [`MAX_COUNT`].
fn count(value: Option<&&str>) -> Option<u64> {
    value
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n <= MAX_COUNT)
}

/// The sum of `field` over the groups whose kind `kinds` accepts; `None` without such a group or when one has no
/// count.
fn group_sum(
    groups: &BTreeMap<(u16, u16), BTreeMap<&str, &str>>,
    field: &str,
    kinds: impl Fn(Option<&str>) -> bool,
) -> Option<u64> {
    let mut total = 0u64;
    let mut any = false;
    for fields in groups.values() {
        if !kinds(fields.get("kind").copied()) {
            continue;
        }
        total = total.checked_add(count(fields.get(field))?)?;
        any = true;
    }
    any.then_some(total)
}

/// The CCD groups of package 0 (kind `ccd`), by group.
fn ccds<'g, 'a>(
    groups: &'g BTreeMap<(u16, u16), BTreeMap<&'a str, &'a str>>,
) -> Vec<(u16, &'g BTreeMap<&'a str, &'a str>)> {
    groups
        .iter()
        .filter(|((package, _), fields)| {
            *package == 0 && fields.get("kind").copied() == Some("ccd")
        })
        .map(|((_, group), fields)| (*group, fields))
        .collect()
}

fn amd(machine: &Machine<'_>) -> bool {
    machine.fact("cpu.vendor") == Some("AuthenticAMD")
}

/// The V-Cache CCD of package 0 ([`cpu_view::vcache_ccd`]) on an AMD CPU.
fn vcache(machine: &Machine<'_>) -> Option<u16> {
    if !amd(machine) {
        return None;
    }
    cpu_view::vcache_ccd(machine.facts?.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// The CCD of package 0 that is not the V-Cache CCD, on a CPU with exactly two CCDs with L3 facts.
fn other_ccd(machine: &Machine<'_>) -> Option<u16> {
    let v = vcache(machine)?;
    let with_l3: Vec<u16> = machine
        .matching("cpu.pkg0.ccd*.l3_bytes")
        .iter()
        .filter_map(|(k, _)| cpu_view::l3_key(k).map(|(_, ccd)| ccd))
        .collect();
    match with_l3.as_slice() {
        [a, b] if *a == v => Some(*b),
        [a, b] if *b == v => Some(*a),
        _ => None,
    }
}

fn l3_of(machine: &Machine<'_>, ccd: u16, profile: &FormatProfile) -> Option<String> {
    let bytes: u64 = machine
        .fact(&format!("cpu.pkg0.ccd{ccd}.l3_bytes"))?
        .parse()
        .ok()?;
    Some(bytes_text(profile, bytes))
}

/// The index of the GPU that draws the frames: the first discrete GPU, else the first integrated one; never
/// Microsoft's software adapter (PCI vendor 1414).
fn render_gpu(machine: &Machine<'_>) -> Option<u32> {
    let real = |i: u32| {
        machine
            .fact(&format!("gpu.{i}.device"))
            .is_none_or(|d| !d.to_ascii_uppercase().starts_with("1414:"))
    };
    let of_kind = |kind: &str| {
        (0..MAX_INDEX).find(|i| {
            machine.fact(&format!("gpu.{i}.kind")) == Some(kind)
                && machine.fact(&format!("gpu.{i}.name")).is_some()
                && real(*i)
        })
    };
    of_kind("discrete").or_else(|| of_kind("integrated"))
}

/// The highest refresh rate any display lists (`display.N.refresh_rates`, "30.00, 60.00 Hz"), in hertz.
fn refresh_max(machine: &Machine<'_>) -> Option<f64> {
    machine
        .matching("display.*.refresh_rates")
        .iter()
        .filter_map(|(_, v)| v.strip_suffix(" Hz"))
        .flat_map(|list| list.split(','))
        .filter_map(|r| r.trim().parse::<f64>().ok())
        .filter(|r| r.is_finite() && *r > 0.0 && *r <= 10_000.0)
        .reduce(f64::max)
}

/// The installed memory: the sum of `memory.N.size` ("32 GiB", "16384 MiB"), in bytes.
fn memory_total(machine: &Machine<'_>) -> Option<u64> {
    let sizes = machine.matching("memory.*.size");
    if sizes.is_empty() {
        return None;
    }
    // A module whose size is not listed would make the sum short.
    if let Some(n) = machine.fact("memory.count")
        && n.parse::<usize>().ok() != Some(sizes.len())
    {
        return None;
    }
    let mut total = 0u64;
    for (_, v) in sizes {
        let (n, unit) = v.split_once(' ')?;
        let n: u64 = n.parse().ok()?;
        let factor: u64 = match unit {
            "MiB" => 1 << 20,
            "GiB" => 1 << 30,
            "TiB" => 1 << 40,
            _ => return None,
        };
        total = total.checked_add(n.checked_mul(factor)?)?;
    }
    (total > 0).then_some(total)
}

/// The sources the service reads on this PC (Ok or Degraded).
fn source_count(sources: &BTreeMap<String, SourceStatus>) -> Option<usize> {
    let n = sources
        .values()
        .filter(|s| matches!(s, SourceStatus::Ok | SourceStatus::Degraded { .. }))
        .count();
    (n > 0).then_some(n)
}

fn named(machine: &Machine<'_>, name: &str, profile: &FormatProfile) -> Option<String> {
    let groups = groups(machine);
    let number = |n: u64| n.to_string();
    match name {
        "cpu_name" => Some(crate::ui::device_names::clean_gpu_name(
            machine.fact("cpu.name")?,
        )),
        "core_count" => group_sum(&groups, "cores", |_| true).map(number),
        "thread_count" => group_sum(&groups, "lps", |_| true).map(number),
        "ccd_count" => {
            let n = ccds(&groups).len();
            (n >= 2).then(|| n.to_string())
        }
        "ccd_cores" => {
            let list = ccds(&groups);
            let cores: Vec<Option<u64>> = list.iter().map(|(_, f)| count(f.get("cores"))).collect();
            match cores.first() {
                Some(Some(first))
                    if list.len() >= 2 && cores.iter().all(|c| *c == Some(*first)) =>
                {
                    Some(number(*first))
                }
                _ => None,
            }
        }
        "vcache_ccd" => vcache(machine).map(|c| c.to_string()),
        "vcache_l3" => l3_of(machine, vcache(machine)?, profile),
        "other_ccd" => other_ccd(machine).map(|c| c.to_string()),
        "other_l3" => l3_of(machine, other_ccd(machine)?, profile),
        "p_core_count" => group_sum(&groups, "cores", |k| k == Some("p_cores")).map(number),
        "e_core_count" => group_sum(&groups, "cores", |k| k == Some("e_cluster")).map(number),
        "render_gpu" => {
            let i = render_gpu(machine)?;
            Some(crate::ui::device_names::clean_gpu_name(
                machine.fact(&format!("gpu.{i}.name"))?,
            ))
        }
        "render_gpu_vram" => {
            let i = render_gpu(machine)?;
            match machine.fact(&format!("gpu.{i}.dedicated_bytes")) {
                Some(b) => Some(bytes_text(profile, b.parse().ok().filter(|b| *b > 0)?)),
                None => machine
                    .fact(&format!("gpu.{i}.vram"))
                    .map(crate::ui::pages::sensors::units_kept),
            }
        }
        "render_gpu_vendor" => {
            let i = render_gpu(machine)?;
            let device = machine
                .fact(&format!("gpu.{i}.device"))?
                .to_ascii_uppercase();
            let (vendor, _) = device.split_once(':')?;
            match vendor {
                "1002" => Some("AMD".to_owned()),
                "10DE" => Some("NVIDIA".to_owned()),
                "8086" => Some("Intel".to_owned()),
                _ => None,
            }
        }
        "gpu_count" => {
            let n = (0..MAX_INDEX)
                .filter(|i| {
                    machine
                        .fact(&format!("gpu.{i}.device"))
                        .is_some_and(|d| !d.to_ascii_uppercase().starts_with("1414:"))
                })
                .count();
            (n > 0).then(|| n.to_string())
        }
        "display_refresh_max" => {
            let hz = refresh_max(machine)?;
            let decimals = if hz.fract() == 0.0 { 0 } else { 2 };
            Some(with_unit(&profile.number(hz, decimals), "Hz"))
        }
        "memory_total" => memory_total(machine).map(|b| bytes_text(profile, b)),
        "source_count" => source_count(machine.sources?).map(|n| n.to_string()),
        _ => more::named(machine, name, profile),
    }
}

#[path = "slots_more.rs"]
mod more;

#[cfg(test)]
#[path = "slots_tests.rs"]
mod tests;
