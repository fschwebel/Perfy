//! The named slots asked for by the lessons of modules 0 to 9 beyond the first set (docs/design/ui.md section
//! 3.10.3): the processor's figures from Perfy's own CPU table (`perfy_analyze::advice::cpus`, offline knowledge
//! checked against the vendor for the reference machine only), its core types, the memory's modules and channels,
//! the graphics processors, the displays, the drives and the board. Facts only, as in [`super`].

use super::{MAX_INDEX, bytes_text, count, groups, render_gpu};
use crate::ui::format::{FormatProfile, UNIT_SPACE, with_unit};
use crate::ui::learn::cond::Machine;
use perfy_analyze::advice::{cpus, part, slots};
use perfy_model::sanitize;
use std::collections::BTreeSet;

/// Longest name a list slot writes per entry, bytes.
const MAX_NAME: usize = 120;
/// Most entries of a list slot.
const MAX_ENTRIES: usize = 8;
/// Perfy's own budget (sensors.md section 1): 15 ms of processor time per second, 1.5 % of one core.
const SELF_BUDGET_PCT: f64 = 1.5;

/// The named slots of this module.
pub const NAMES: [&str; 24] = [
    "cpu_ppt",
    "cpu_tjmax",
    "cpu_base_power",
    "cpu_turbo_power",
    "e_cluster_count",
    "e_cluster_l2",
    "fast_l3",
    "compact_l3",
    "memory_rated_speed",
    "memory_channels",
    "memory_peak_bandwidth",
    "memory_slot_list",
    "render_gpu_bar",
    "render_gpu_rebar",
    "igpu_name",
    "igpu_vram",
    "display_frame_period",
    "display_vrr",
    "disk_list",
    "nvme_model",
    "system_disk",
    "board_name",
    "self_budget_share",
    "battery_design",
];

fn watts(w: u16) -> String {
    with_unit(&w.to_string(), "W")
}

fn shown(text: &str) -> String {
    sanitize::text(text.trim(), MAX_NAME)
}

/// "A and B", "A, B and C".
fn joined(list: &[String]) -> Option<String> {
    match list {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

/// The row of Perfy's CPU table for `cpu.name`.
fn spec(machine: &Machine<'_>) -> Option<&'static cpus::CpuSpec> {
    cpus::find(machine.fact("cpu.name")?).map(|m| m.spec)
}

/// The core groups with an efficiency class, on an AMD CPU whose groups have two classes or more: (class, cores,
/// L3 bytes) of each.
fn classes(machine: &Machine<'_>) -> Option<Vec<(u8, u64, Option<u64>)>> {
    if machine.fact("cpu.vendor") != Some("AuthenticAMD") {
        return None;
    }
    let list: Vec<(u8, u64, Option<u64>)> = groups(machine)
        .values()
        .map(|f| {
            let class = f.get("efficiency_class")?.parse::<u8>().ok()?;
            let cores = count(f.get("cores"))?;
            Some((class, cores, f.get("l3_bytes").and_then(|v| v.parse().ok())))
        })
        .collect::<Option<Vec<_>>>()?;
    let distinct: BTreeSet<u8> = list.iter().map(|(c, _, _)| *c).collect();
    (distinct.len() >= 2).then_some(list)
}

/// The cores and largest L3 of the highest class (`fast`) or of the lower ones.
fn class_part(machine: &Machine<'_>, fast: bool) -> Option<(u64, Option<u64>)> {
    let list = classes(machine)?;
    let top = list.iter().map(|(c, _, _)| *c).max()?;
    let mut cores = 0u64;
    let mut l3: Option<u64> = None;
    for (c, n, size) in list {
        if (c == top) == fast {
            cores = cores.checked_add(n)?;
            l3 = l3.max(size);
        }
    }
    Some((cores, l3))
}

/// The populated memory modules (`memory.N.size` present), by index.
fn modules(machine: &Machine<'_>) -> Vec<u32> {
    (0..MAX_INDEX)
        .filter(|i| machine.fact(&format!("memory.{i}.size")).is_some())
        .collect()
}

/// The channel of module `i` (`advice::slots::channel_of`); `None` when unknown.
fn channel(machine: &Machine<'_>, i: u32) -> Option<String> {
    match slots::channel_of(
        machine.fact(&format!("memory.{i}.bank")),
        machine.fact(&format!("memory.{i}.locator")),
    ) {
        slots::Channel::Known(p) => Some(p.channel),
        slots::Channel::Unknown(_) => None,
    }
}

/// The channels the populated modules use; `None` when one module's channel is unknown.
fn channels(machine: &Machine<'_>) -> Option<usize> {
    let list = modules(machine);
    if list.is_empty() {
        return None;
    }
    let found: Option<BTreeSet<String>> = list.iter().map(|i| channel(machine, *i)).collect();
    Some(found?.len())
}

/// "6000 MT/s" as 6000.
fn mts(text: &str) -> Option<u32> {
    text.strip_suffix(" MT/s")?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|v| (100..=100_000).contains(v))
}

/// The rated speed every module's part number decodes to.
fn rated(machine: &Machine<'_>) -> Option<u32> {
    let parts = machine.matching("memory.*.part_number");
    if parts.is_empty() {
        return None;
    }
    let speeds: BTreeSet<u32> = parts
        .iter()
        .map(|(_, v)| part::decode(v).map(|p| p.rated_mts))
        .collect::<Option<BTreeSet<u32>>>()?;
    match speeds.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

/// The first integrated GPU (never Microsoft's 1414: software adapter).
fn igpu(machine: &Machine<'_>) -> Option<u32> {
    (0..MAX_INDEX).find(|i| {
        machine.fact(&format!("gpu.{i}.kind")) == Some("integrated")
            && machine
                .fact(&format!("gpu.{i}.device"))
                .is_none_or(|d| !d.to_ascii_uppercase().starts_with("1414:"))
    })
}

/// The highest rate of one display's `refresh_rates` list.
fn display_max(text: &str) -> Option<f64> {
    text.strip_suffix(" Hz")?
        .split(',')
        .filter_map(|r| r.trim().parse::<f64>().ok())
        .filter(|r| r.is_finite() && *r > 0.0 && *r <= 10_000.0)
        .reduce(f64::max)
}

/// The class word of a disk class.
fn class_word(class: &str) -> &'static str {
    match class {
        "nvme" => "NVMe SSD",
        "ssd" => "SSD",
        "hdd" => "hard disk",
        _ => "unknown type",
    }
}

/// The disks by index: (model, class).
fn disks<'a>(machine: &Machine<'a>) -> Vec<(u32, &'a str, Option<&'a str>)> {
    (0..MAX_INDEX)
        .filter_map(|i| {
            let model = machine.fact(&format!("disk.{i}.model"))?;
            Some((i, model, machine.fact(&format!("disk.{i}.class"))))
        })
        .collect()
}

/// `v` with two significant digits (`0.047`, `0.75`, `1.5`), at least one decimal.
fn two_digits(profile: &FormatProfile, v: f64) -> Option<String> {
    if !v.is_finite() || v <= 0.0 {
        return None;
    }
    let magnitude = v.log10().floor();
    let decimals = (1.0 - magnitude).clamp(1.0, 12.0) as usize;
    Some(profile.number(v, decimals))
}

/// The value of one of [`NAMES`]; `None` for another name or without a value.
pub fn named(machine: &Machine<'_>, name: &str, profile: &FormatProfile) -> Option<String> {
    match name {
        "cpu_ppt" => match spec(machine)?.power {
            cpus::Power::Amd { ppt_w, .. } => ppt_w.map(watts),
            cpus::Power::Intel { .. } | cpus::Power::Server { .. } => None,
        },
        "cpu_tjmax" => spec(machine)?
            .tjmax_c
            .map(|t| format!("{t}{UNIT_SPACE}degrees Celsius")),
        "cpu_base_power" | "cpu_turbo_power" => match spec(machine)?.power {
            cpus::Power::Intel {
                base_w, turbo_w, ..
            } => Some(watts(if name == "cpu_base_power" {
                base_w
            } else {
                turbo_w
            })),
            cpus::Power::Amd { .. } | cpus::Power::Server { .. } => None,
        },
        "e_cluster_count" => {
            let n = groups(machine)
                .values()
                .filter(|f| f.get("kind").copied() == Some("e_cluster"))
                .count();
            (n > 0).then(|| n.to_string())
        }
        "e_cluster_l2" => {
            let sizes: BTreeSet<u64> = groups(machine)
                .values()
                .filter(|f| f.get("kind").copied() == Some("e_cluster"))
                .map(|f| f.get("l2_bytes").and_then(|v| v.parse::<u64>().ok()))
                .collect::<Option<BTreeSet<u64>>>()?;
            match sizes.into_iter().collect::<Vec<_>>().as_slice() {
                [one] if *one > 0 => Some(bytes_text(profile, *one)),
                _ => None,
            }
        }
        "fast_l3" => class_part(machine, true)?
            .1
            .filter(|b| *b > 0)
            .map(|b| bytes_text(profile, b)),
        "compact_l3" => class_part(machine, false)?
            .1
            .filter(|b| *b > 0)
            .map(|b| bytes_text(profile, b)),
        "memory_rated_speed" => rated(machine).map(|v| with_unit(&v.to_string(), "MT/s")),
        "memory_channels" => channels(machine).map(|n| n.to_string()),
        "memory_peak_bandwidth" => {
            let speed = modules(machine)
                .iter()
                .map(|i| mts(machine.fact(&format!("memory.{i}.configured_speed"))?))
                .collect::<Option<Vec<u32>>>()?
                .into_iter()
                .min()?;
            let n = channels(machine)?;
            // 8 bytes per transfer and channel; MT/s times bytes is MB/s, in decimal GB/s.
            let gbs = f64::from(speed) * 8.0 * n as f64 / 1000.0;
            Some(with_unit(&profile.number(gbs, 1), "GB/s"))
        }
        "memory_slot_list" => {
            let list: Vec<String> = modules(machine)
                .iter()
                .take(MAX_ENTRIES)
                .map(|i| {
                    let locator = shown(machine.fact(&format!("memory.{i}.locator"))?);
                    Some(match channel(machine, *i) {
                        Some(c) if c.len() == 1 => format!("{locator} (channel {c})"),
                        Some(c) => format!("{locator} ({})", shown(&c)),
                        None => locator,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            joined(&list)
        }
        "render_gpu_bar" => {
            let i = render_gpu(machine)?;
            machine
                .fact(&format!("gpu.{i}.bar_max"))
                .map(crate::ui::pages::sensors::units_kept)
        }
        "render_gpu_rebar" => {
            let i = render_gpu(machine)?;
            match machine.fact(&format!("gpu.{i}.resizable_bar"))? {
                v @ ("on" | "off") => Some(v.to_owned()),
                _ => None,
            }
        }
        "igpu_name" => {
            let i = igpu(machine)?;
            Some(crate::ui::device_names::clean_gpu_name(
                machine.fact(&format!("gpu.{i}.name"))?,
            ))
        }
        "igpu_vram" => {
            let i = igpu(machine)?;
            match machine.fact(&format!("gpu.{i}.vram")) {
                Some(v) => Some(crate::ui::pages::sensors::units_kept(v)),
                None => {
                    let b: u64 = machine
                        .fact(&format!("gpu.{i}.dedicated_bytes"))?
                        .parse()
                        .ok()?;
                    (b > 0).then(|| bytes_text(profile, b))
                }
            }
        }
        "display_frame_period" => {
            let hz = super::refresh_max(machine).filter(|hz| (1.0..=1000.0).contains(hz))?;
            Some(with_unit(&profile.number(1000.0 / hz, 1), "ms"))
        }
        "display_vrr" => {
            let best = machine
                .matching("display.*.refresh_rates")
                .into_iter()
                .filter_map(|(k, v)| Some((k, display_max(v)?)))
                .reduce(|a, b| if b.1 > a.1 { b } else { a })?;
            let index = best.0.strip_suffix(".refresh_rates")?;
            match machine.fact(&format!("{index}.vrr"))? {
                "not advertised" => None,
                v => Some(crate::ui::pages::sensors::units_kept(v)),
            }
        }
        "disk_list" => {
            let list: Vec<String> = disks(machine)
                .iter()
                .take(MAX_ENTRIES)
                .map(|(_, model, class)| {
                    format!("{} ({})", shown(model), class_word(class.unwrap_or("")))
                })
                .collect();
            (!list.is_empty()).then(|| list.join(", "))
        }
        "nvme_model" => {
            let list = disks(machine);
            let system = |i: u32| machine.fact(&format!("disk.{i}.system")) == Some("yes");
            list.iter()
                .filter(|(_, _, c)| *c == Some("nvme"))
                .min_by_key(|(i, _, _)| (!system(*i), *i))
                .map(|(_, model, _)| shown(model))
        }
        "system_disk" => disks(machine)
            .iter()
            .find(|(i, _, _)| machine.fact(&format!("disk.{i}.system")) == Some("yes"))
            .map(|(_, model, _)| shown(model)),
        "board_name" => {
            let maker = machine.fact("board.manufacturer")?;
            let product = machine.fact("board.product")?;
            Some(format!("{} {}", shown(maker), shown(product)))
        }
        "battery_design" => {
            // The first system battery that reports watt-hours; the collector writes "56.0 Wh" with a point.
            let i = (0..MAX_INDEX).find(|i| {
                machine.fact(&format!("battery.{i}.kind")) == Some("system")
                    && machine.fact(&format!("battery.{i}.units")) == Some("mWh")
            })?;
            let wh: f64 = machine
                .fact(&format!("battery.{i}.design"))?
                .strip_suffix(" Wh")?
                .trim()
                .parse()
                .ok()
                .filter(|w: &f64| w.is_finite() && *w > 0.0 && *w <= 10_000.0)?;
            Some(with_unit(&profile.number(wh, 1), "Wh"))
        }
        "self_budget_share" => {
            let lps = super::named(machine, "thread_count", profile)?
                .parse::<f64>()
                .ok()
                .filter(|n| *n >= 1.0)?;
            two_digits(profile, SELF_BUDGET_PCT / lps).map(|v| with_unit(&v, "%"))
        }
        _ => None,
    }
}

/// The facts of a machine by key (for the tests).
#[cfg(test)]
pub fn facts(list: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[cfg(test)]
#[path = "slots_more_tests.rs"]
mod tests;
