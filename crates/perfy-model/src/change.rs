//! Importance of an inventory change event (D11, DEC-134; docs/dev/proposals-2026-10-12.md P2 option A), shared by
//! the collector, which keeps the important events of a window under the wire's event cap, and the window, which
//! ranks and names them.
//!
//! Three tiers:
//! - [`ChangeTier::Setting`]: a setting or a part changed (BIOS, microcode, memory speed and timings, X3D, power
//!   plan, VBS and HVCI, GPU and driver, Windows build, and any key not listed as minor);
//! - [`ChangeTier::Device`]: a device count changed (`gpu.count`, `disk.count`, `net.count`) and was not reverted
//!   within [`REVERT_WINDOW_US`];
//! - [`ChangeTier::Minor`]: agent facts (Game Mode, BitLocker, `not_available.*`), PATH entries, OEM tool and SMBIOS
//!   details, error texts, instance fields of disks and network adapters, count changes reverted within
//!   [`REVERT_WINDOW_US`] (adapters and USB sticks that come and go at boot), and a new fact (a key without an old
//!   value, other than a count: the first snapshot after an upgrade that records a new key, such as
//!   `cpu.pkg0.ccd0.l3_bytes`, BC-978).

/// A count change reverted within this time is minor (10 min, proposals P2 option A).
pub const REVERT_WINDOW_US: i64 = 600_000_000;

/// The importance of a change event, most important first (the derived order ranks them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangeTier {
    Setting,
    Device,
    Minor,
}

/// The tier of `key` alone, before the reversion check of [`tiers`].
pub fn key_tier(key: &str) -> ChangeTier {
    let family = key.split('.').next().unwrap_or(key);
    if key.ends_with("error") {
        return ChangeTier::Minor;
    }
    match family {
        "game_mode" | "bitlocker" | "not_available" | "path" | "oemtool" | "smbios" => {
            ChangeTier::Minor
        }
        _ if key.ends_with(".count") => ChangeTier::Device,
        "disk" | "net" => ChangeTier::Minor,
        _ => ChangeTier::Setting,
    }
}

/// One inventory change event: its time (UTC microseconds), key, and old and new values (`None` when absent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeEvent<'a> {
    pub at_us: i64,
    pub key: &'a str,
    pub old: Option<&'a str>,
    pub new: Option<&'a str>,
}

/// The tier of each event of `events` (same order): [`key_tier`], with a new fact (no old value) of the setting tier
/// made minor (BC-978), and a device count change that is reverted within [`REVERT_WINDOW_US`] (the same key goes
/// back to its old value) made minor, as is its revert.
pub fn tiers(events: &[ChangeEvent<'_>]) -> Vec<ChangeTier> {
    let mut out: Vec<ChangeTier> = events
        .iter()
        .map(|e| match key_tier(e.key) {
            ChangeTier::Setting if e.old.is_none() => ChangeTier::Minor,
            t => t,
        })
        .collect();
    let mut device: Vec<usize> = (0..events.len())
        .filter(|&i| out.get(i) == Some(&ChangeTier::Device))
        .collect();
    device.sort_by_key(|&i| events.get(i).map(|e| (e.key, e.at_us)));
    for (n, &i) in device.iter().enumerate() {
        let Some(a) = events.get(i) else { continue };
        for &j in device.iter().skip(n.saturating_add(1)) {
            let Some(b) = events.get(j) else { continue };
            if b.key != a.key || b.at_us.saturating_sub(a.at_us) > REVERT_WINDOW_US {
                break;
            }
            if b.new == a.old {
                for k in [i, j] {
                    if let Some(t) = out.get_mut(k) {
                        *t = ChangeTier::Minor;
                    }
                }
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_parts_are_the_first_tier() {
        for key in [
            "bios.version",
            "cpu.microcode",
            "memory.0.configured_speed",
            "memory.1.speed",
            "power.plan",
            "x3d.service",
            "system.manufacturer",
            "os.build",
            "gpu.0.driver",
        ] {
            assert_eq!(key_tier(key), ChangeTier::Setting, "{key}");
        }
    }

    #[test]
    fn device_counts_are_the_second_tier() {
        for key in ["gpu.count", "disk.count", "net.count"] {
            assert_eq!(key_tier(key), ChangeTier::Device, "{key}");
        }
    }

    #[test]
    fn agent_facts_list_positions_and_errors_are_minor() {
        for key in [
            "game_mode",
            "bitlocker.c",
            "not_available.game_mode",
            "disk.1.model",
            "net.0.alias",
            "net.1.entity",
            "path.001.dir",
            "x3d.error",
            "oemtool.name",
            "smbios.version",
        ] {
            assert_eq!(key_tier(key), ChangeTier::Minor, "{key}");
        }
    }

    fn ev<'a>(at_s: i64, key: &'a str, old: &'a str, new: &'a str) -> ChangeEvent<'a> {
        ChangeEvent {
            at_us: at_s * 1_000_000,
            key,
            old: Some(old),
            new: Some(new),
        }
    }

    #[test]
    fn a_count_change_reverted_within_10_min_is_minor_with_its_revert() {
        let e = [
            ev(0, "net.count", "5", "2"),
            ev(300, "bios.version", "1", "2"),
            ev(599, "net.count", "2", "5"),
        ];
        assert_eq!(
            tiers(&e),
            [ChangeTier::Minor, ChangeTier::Setting, ChangeTier::Minor]
        );
    }

    #[test]
    fn a_count_change_kept_for_more_than_10_min_is_a_device_change() {
        let e = [
            ev(0, "disk.count", "3", "4"),
            ev(601, "disk.count", "4", "3"),
        ];
        assert_eq!(tiers(&e), [ChangeTier::Device, ChangeTier::Device]);
    }

    #[test]
    fn a_further_count_change_is_not_a_revert() {
        let e = [
            ev(0, "disk.count", "3", "4"),
            ev(60, "disk.count", "4", "5"),
        ];
        assert_eq!(tiers(&e), [ChangeTier::Device, ChangeTier::Device]);
    }

    #[test]
    fn the_revert_check_does_not_depend_on_the_input_order() {
        let e = [
            ev(599, "net.count", "2", "5"),
            ev(0, "gpu.count", "1", "2"),
            ev(0, "net.count", "5", "2"),
        ];
        assert_eq!(
            tiers(&e),
            [ChangeTier::Minor, ChangeTier::Device, ChangeTier::Minor]
        );
    }

    /// BC-978: a fact the inventory did not record before (the L3 sizes after an upgrade) is minor; a setting that
    /// changes or goes away stays a setting change, and a device count that appears stays a device change.
    #[test]
    fn a_new_fact_is_a_minor_change() {
        let new = |key| ChangeEvent {
            at_us: 0,
            key,
            old: None,
            new: Some("100663296"),
        };
        let gone = ChangeEvent {
            old: Some("2"),
            new: None,
            ..new("bios.version")
        };
        let e = [
            new("cpu.pkg0.ccd0.l3_bytes"),
            new("cpu.pkg0.ccd1.l3_bytes"),
            ev(0, "bios.version", "1", "2"),
            gone,
            new("gpu.count"),
        ];
        assert_eq!(
            tiers(&e),
            [
                ChangeTier::Minor,
                ChangeTier::Minor,
                ChangeTier::Setting,
                ChangeTier::Setting,
                ChangeTier::Device
            ]
        );
    }

    #[test]
    fn no_events_give_no_tiers() {
        assert!(tiers(&[]).is_empty());
    }
}
