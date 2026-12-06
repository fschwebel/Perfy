//! Whether the PC is a laptop (249 ADVICE-CONFIG, AR-07): one test, read by every day-0 rule and by the window
//! (`perfy::ui::facts::laptop`), from the inventory's lid, battery and chassis facts. A laptop's firmware rarely offers
//! the desktop BIOS settings (memory profile, Re-Size BAR, fan curves), its built-in screen may run on the integrated
//! graphics, and a BIOS flash needs the power adapter.
//!
//! Inventory values are external input: the test trims them, never indexes and never panics (AGENTS.md section 15).

/// The SMBIOS chassis forms of a portable PC (`system.chassis`, `perfy_collect::inventory_platform::chassis_name`):
/// the named ones, and DSP0134's Portable (0x08), Hand Held (0x0B) and Sub Notebook (0x0E), stored as their codes
/// (item 456, review 447 D-02: the lessons counted these three as laptops and Advice did not).
pub const PORTABLE_CHASSIS: [&str; 8] = [
    "laptop",
    "notebook",
    "tablet",
    "convertible",
    "detachable",
    "type 0x08",
    "type 0x0B",
    "type 0x0E",
];

/// Most `battery.<i>.kind` facts looked at: the collector's bound on the battery interfaces it reads.
const MAX_BATTERY_ROWS: u64 = 8;

/// Whether the inventory facts (`fact` gives a key's value) describe a laptop: a lid (`system.lid` yes), or a system
/// battery that is not a UPS: `battery.count` above the number of `battery.<i>.kind` = `ups` (item 225: a desktop on a
/// UPS is not a laptop). When every such battery's kind is `unreported` (its driver refused the information, which a
/// UPS's HID driver can do too), the chassis decides: a portable form or no chassis fact is a laptop, any other form is
/// not. Without a lid and without a battery count, a portable chassis form is a laptop (AR-07: an inventory taken
/// before the battery facts existed).
pub fn is_laptop<'a>(fact: impl Fn(&str) -> Option<&'a str>) -> bool {
    let lid = fact("system.lid").map(str::trim);
    if lid == Some("yes") {
        return true;
    }
    let portable = |missing: bool| {
        fact("system.chassis")
            .map(str::trim)
            .map_or(missing, |c| PORTABLE_CHASSIS.contains(&c))
    };
    let Some(count) = fact("battery.count") else {
        return lid.is_none() && portable(false);
    };
    let Ok(count) = count.trim().parse::<u64>() else {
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
        return portable(true);
    }
    true
}

/// The inventory keys [`is_laptop`] reads, for the evidence of a rule that names the laptop.
pub const LAPTOP_KEYS: [&str; 3] = ["system.lid", "system.chassis", "battery.count"];

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop(facts: &[(&str, &str)]) -> bool {
        is_laptop(|k| facts.iter().find(|(key, _)| *key == k).map(|(_, v)| *v))
    }

    /// Item 225: a lid or a battery that is not a UPS makes a laptop; a desktop on a UPS, a count of 0 and a count
    /// that is not a number do not.
    #[test]
    fn a_laptop_has_a_lid_or_a_battery_that_is_not_a_ups() {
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
                laptop(&[("system.lid", " yes ")]),
                laptop(&[("battery.count", "1")]),
                laptop(&unreported),
                laptop(&unreported_on("notebook")),
                laptop(&ups_and_own),
                laptop(&ups),
                laptop(&[("battery.count", "0")]),
                laptop(&[("battery.count", "two")]),
                laptop(&[("system.lid", "no")]),
                // A desktop whose UPS driver refuses the battery information (security review of 225).
                laptop(&unreported_on("desktop")),
                laptop(&unreported_on("type 0x07")),
            ],
            [
                true, true, true, true, true, false, false, false, false, false, false
            ]
        );
    }

    /// AR-07: without lid and battery facts the chassis form decides; a lid fact of "no" is not overridden by it.
    #[test]
    fn without_lid_and_battery_facts_a_portable_chassis_is_a_laptop() {
        assert!(laptop(&[("system.chassis", "notebook")]));
        // Item 456: DSP0134's Portable, Hand Held and Sub Notebook, stored as their codes.
        for code in ["type 0x08", "type 0x0B", "type 0x0E"] {
            assert!(laptop(&[("system.chassis", code)]), "{code}");
        }
        assert!(!laptop(&[("system.chassis", "type 0x07")]), "a tower");
        assert!(laptop(&[("system.chassis", " convertible ")]));
        assert!(!laptop(&[("system.chassis", "desktop")]));
        assert!(!laptop(&[]));
        assert!(!laptop(&[
            ("system.lid", "no"),
            ("system.chassis", "notebook")
        ]));
    }
}
