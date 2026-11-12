//! The inventory facts as one flat lookup, key to value: what the Hardware support card ([`crate::ui::support`])
//! and Know your PC ([`crate::ui::learn`]) read of the service's inventory snapshot. Keys and values are external
//! input: a lookup never indexes, never panics, and every value is trimmed; a blank value reads as absent
//! (AGENTS.md section 15).

use perfy_wire::ui::InventorySnapshot;
use std::collections::BTreeMap;

/// The facts of a snapshot by key; of two items with one key, the later one is kept.
pub fn from_snapshot(snapshot: &InventorySnapshot) -> BTreeMap<String, String> {
    snapshot
        .items
        .iter()
        .map(|i| (i.key.as_str().to_owned(), i.value.clone()))
        .collect()
}

/// The facts of the window's model; `None` while the service has sent no snapshot.
pub fn from_model(model: &crate::ui::model::Model) -> Option<BTreeMap<String, String>> {
    model
        .inventory
        .as_ref()
        .and_then(Option::as_ref)
        .map(from_snapshot)
}

/// The value of `key`, trimmed; `None` without facts, for an absent key and for a blank value.
pub fn fact<'a>(facts: Option<&'a BTreeMap<String, String>>, key: &str) -> Option<&'a str> {
    facts?.get(key).map(|v| v.trim()).filter(|v| !v.is_empty())
}

/// Most `battery.<i>.kind` facts looked at: the collector's bound on the battery interfaces it reads.
const MAX_BATTERY_ROWS: u64 = 8;

/// The SMBIOS chassis forms of a portable PC (`system.chassis`, `inventory_platform::chassis_name`).
const PORTABLE_CHASSIS: [&str; 5] = ["laptop", "notebook", "tablet", "convertible", "detachable"];

/// Whether the inventory facts (`fact` gives a key's value) describe a laptop: a lid (`system.lid` yes), or a
/// system battery that is not a UPS: `battery.count` above the number of `battery.<i>.kind` = `ups` (item 225: a
/// desktop on a UPS is not a laptop). When every such battery's kind is `unreported` (its driver refused the
/// information, which a UPS's HID driver can do too), the chassis decides: a portable form or no chassis fact is a
/// laptop, any other form is not.
pub fn laptop<'a>(fact: impl Fn(&str) -> Option<&'a str>) -> bool {
    if fact("system.lid").map(str::trim) == Some("yes") {
        return true;
    }
    let Some(count) = fact("battery.count").and_then(|v| v.trim().parse::<u64>().ok()) else {
        return false;
    };
    let kinds: Vec<Option<&str>> = (0..count.min(MAX_BATTERY_ROWS))
        .map(|i| fact(&format!("battery.{i}.kind")).map(str::trim))
        .collect();
    let ups = kinds.iter().filter(|k| **k == Some("ups")).count();
    let unreported = kinds.iter().filter(|k| **k == Some("unreported")).count();
    let own = count.saturating_sub(u64::try_from(ups).unwrap_or(u64::MAX));
    if own == 0 {
        return false;
    }
    if own == u64::try_from(unreported).unwrap_or(0) {
        return fact("system.chassis")
            .map(str::trim)
            .is_none_or(|c| PORTABLE_CHASSIS.contains(&c));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::ui::{InventoryItem, InventoryKey};

    fn snapshot(items: &[(&str, &str)]) -> InventorySnapshot {
        InventorySnapshot {
            taken_at: perfy_model::time::Timestamp::from_secs(0),
            items: items
                .iter()
                .map(|(k, v)| InventoryItem {
                    key: InventoryKey::new(k).expect("a key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        }
    }

    /// Item 225: a lid or a battery that is not a UPS makes a laptop; a desktop on a UPS, a count of 0 and a count
    /// that is not a number do not.
    #[test]
    fn a_laptop_has_a_lid_or_a_battery_that_is_not_a_ups() {
        let is_laptop = |facts: &[(&str, &str)]| {
            laptop(|k| facts.iter().find(|(key, _)| *key == k).map(|(_, v)| *v))
        };
        let ups = [("battery.count", "1"), ("battery.0.kind", "ups")];
        let ups_and_own = [
            ("battery.count", "2"),
            ("battery.0.kind", "ups"),
            ("battery.1.kind", "system"),
        ];
        let unreported = [("battery.count", "1"), ("battery.0.kind", "unreported")];
        let unreported_on = |chassis: &'static str| {
            [
                ("battery.count", "1"),
                ("battery.0.kind", "unreported"),
                ("system.chassis", chassis),
            ]
        };
        assert_eq!(
            [
                is_laptop(&[("system.lid", " yes ")]),
                is_laptop(&[("battery.count", "1")]),
                is_laptop(&unreported),
                is_laptop(&unreported_on("notebook")),
                is_laptop(&ups_and_own),
                is_laptop(&ups),
                is_laptop(&[("battery.count", "0")]),
                is_laptop(&[("battery.count", "two")]),
                is_laptop(&[("system.lid", "no")]),
                // A desktop whose UPS driver refuses the battery information (security review of 225).
                is_laptop(&unreported_on("desktop")),
                is_laptop(&unreported_on("type 0x07")),
            ],
            [
                true, true, true, true, true, false, false, false, false, false, false
            ]
        );
    }

    #[test]
    fn a_fact_is_trimmed_and_a_blank_one_is_absent() {
        let facts = from_snapshot(&snapshot(&[
            ("cpu.name", "  Ryzen 9  "),
            ("gpu.0.name", "   "),
            ("cpu.name", "AMD Ryzen 9 9950X3D"),
        ]));
        assert_eq!(fact(Some(&facts), "cpu.name"), Some("AMD Ryzen 9 9950X3D"));
        assert_eq!(fact(Some(&facts), "gpu.0.name"), None);
        assert_eq!(fact(Some(&facts), "disk.0.model"), None);
        assert_eq!(fact(None, "cpu.name"), None);
    }
}
