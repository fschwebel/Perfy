//! Battery and sleep facts of the inventory (LAP-05; docs/design/sensors.md section 12): the system batteries'
//! static information from the battery class driver, and the lid and Modern Standby from the power manager's
//! capabilities (PG-11). The chassis type is an SMBIOS fact (`platform::smbios_items`).
//!
//! - `battery.count`: the system batteries with a tag ("0" on a desktop), written when every interface was read or
//!   a system battery was (then a lower bound beside `battery.error`): with an interface not read and no system
//!   battery read, the count is not known and is left out, never "0" (N4-W2C-04, BC-2702: a laptop whose battery
//!   the service cannot open is not a desktop); `battery.<i>.{name,maker,chemistry,kind,
//!   units,design}` for each, in enumeration order (#85 class: indexed keys; acceptable for one or two fixed
//!   battery slots); `battery.error` when the interfaces could not be listed, an interface could not be read, the
//!   read did not end within [`BATTERY_WAIT`] (`timed out`), or an earlier read is still waiting
//!   ([`STILL_WAITING`]): the queries are synchronous and have no timeout, so they run on a worker under the
//!   inventory's bounded wait ([`super::wait_for`]) with a place of their own ([`BATTERY_READS`]), and the snapshot
//!   completes. A battery read that never returns keeps that place, so the later snapshots start none, and the file
//!   reads (the X3D driver version, the OEM tools, `.wslconfig`) keep their own places (N4-W2C-02, BC-2701).
//!   Names are the driver's strings, escaped and cut to [`NAME_BYTES`] bytes (`sanitize::text`); the unique ID,
//!   the serial number and the manufacture date are never asked for (`perfy_win::battery` cannot name them).
//!   Full-charge capacity and cycles are series of the `battery` source, not facts (LAP-T13). A battery whose driver
//!   refuses its information (`perfy_win::battery::refused`, item 225, BC-2940) is counted and listed with its
//!   names, `.kind` = `unreported` and `.refused` = the driver's answer, not as a read error: a refused query costs
//!   only its own fields.
//! - `battery.source` (item 225), only while the power manager reports a system battery: `driver` when the battery
//!   driver gave the information of a battery, `power manager` when it gave none (no interface listed, opened or
//!   answering, or the read timed out): the charge, energy and rate then come from the power manager alone, and
//!   the window still shows the battery.
//! - `system.lid`, `sleep.modern_standby` (`yes`, `no`): `SYSTEM_POWER_CAPABILITIES.LidPresent` and `AoAc`;
//!   `sleep.error` when the capabilities cannot be read. `sleep` is not a volatile family (LAP-T14: `power` is, and
//!   the Advice refresh replaces it whole).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::Facts;
use crate::providers::battery::{OpenBattery, read_listed, read_reopening};
use perfy_win::battery::{self, Capabilities, Info};
use perfy_win::power;
use std::time::Duration;

/// Longest wait for the battery reads of one snapshot.
pub const BATTERY_WAIT: Duration = Duration::from_secs(5);
/// Most battery reads left waiting at once: one (a snapshot's battery reads run as one worker).
pub const MAX_WAITING_BATTERY_READS: usize = 1;
/// The places of the battery reads, apart from the file reads' (`super::WSLCONFIG_READS` and the others).
pub static BATTERY_READS: super::Places = super::Places::new(MAX_WAITING_BATTERY_READS);
/// `battery.error` of a snapshot that starts no battery read because an earlier one is still waiting.
pub const STILL_WAITING: &str = "an earlier battery read is still waiting";
/// Most battery interfaces read: the provider's bound ([`crate::providers::battery::read_listed`]).
pub const MAX_BATTERIES: usize = crate::providers::battery::MAX_BATTERIES;
/// Longest battery name or maker kept, in bytes after escaping.
pub const NAME_BYTES: usize = 64;

/// One battery interface as read: its static information (`Err`: the driver's refusal as text, item 225) and its
/// two strings (`None` when a string query failed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryRead {
    pub info: Result<Info, String>,
    pub name: Option<String>,
    pub maker: Option<String>,
}

/// What one interface gave: a battery, an empty slot, or the error text.
pub type Slot = Result<Option<BatteryRead>, String>;

/// `battery.source` while the power manager reports a system battery (`present`): `driver` when the battery
/// driver gave a battery's information, else `power manager`.
fn source_item(facts: &mut Facts, present: Option<bool>, from_driver: bool) {
    if present == Some(true) {
        let source = if from_driver {
            "driver"
        } else {
            "power manager"
        };
        facts.put("battery.source", source);
    }
}

/// The battery facts of one read ([`read_batteries`]; `Err` when the interfaces could not be listed), with the
/// presence the power manager reports (`None`: not known).
pub fn battery_items(facts: &mut Facts, read: &Result<Vec<Slot>, String>, present: Option<bool>) {
    let slots = match read {
        Ok(slots) => slots,
        Err(e) => {
            facts.put("battery.error", e);
            source_item(facts, present, false);
            return;
        }
    };
    // The system batteries, and the batteries whose kind the driver did not say (their information refused).
    let system: Vec<&BatteryRead> = slots
        .iter()
        .filter_map(|s| s.as_ref().ok().and_then(Option::as_ref))
        .filter(|b| b.info.as_ref().map_or(true, Info::system))
        .collect();
    let errors: Vec<&String> = slots.iter().filter_map(|s| s.as_ref().err()).collect();
    if errors.is_empty() || !system.is_empty() {
        facts.put("battery.count", &system.len().to_string());
    }
    for (i, b) in system.iter().enumerate() {
        let k = |name: &str| format!("battery.{i}.{name}");
        for (key, text) in [("name", &b.name), ("maker", &b.maker)] {
            if let Some(t) = text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                facts.put(&k(key), &perfy_model::sanitize::text(t, NAME_BYTES));
            }
        }
        let info = match &b.info {
            Ok(info) => info,
            Err(refusal) => {
                facts.put(&k("kind"), "unreported");
                facts.put(&k("refused"), refusal);
                continue;
            }
        };
        let chemistry = info.chemistry_text();
        if !chemistry.is_empty() {
            facts.put(&k("chemistry"), &chemistry);
        }
        facts.put(&k("kind"), if info.short_term() { "ups" } else { "system" });
        facts.put(
            &k("units"),
            if info.relative() { "relative" } else { "mWh" },
        );
        let design = if info.relative() {
            info.designed_capacity().map(|c| c.to_string())
        } else {
            info.designed_mwh()
                .map(|mwh| format!("{:.1} Wh", f64::from(mwh) / 1000.0))
        };
        if let Some(d) = design {
            facts.put(&k("design"), &d);
        }
    }
    if let Some(first) = errors.first() {
        let more = errors.len().saturating_sub(1);
        let text = if more == 0 {
            (*first).clone()
        } else {
            format!("{first} (and {more} more)")
        };
        facts.put("battery.error", &text);
    }
    source_item(facts, present, system.iter().any(|b| b.info.is_ok()));
}

/// Reads every battery interface (at most [`MAX_BATTERIES`]): opens it (`GENERIC_READ`; the tag query waits 0 ms),
/// reads its information and its two strings. A query that fails after the open is tried once on a new open
/// (`providers::battery::read_reopening`, N4-WIN-09: a battery swapped since the open has a new tag). A listing of
/// more interfaces adds the error [`truncated`], so that the read counts as incomplete (W2CR-F05).
pub fn read_batteries() -> Result<Vec<Slot>, String> {
    let paths = battery::interface_paths().map_err(|e| format!("battery interfaces: {e}"))?;
    Ok(read_slots(&paths, |path| battery::Battery::open(path)))
}

/// [`read_batteries`] over listed interfaces `paths`, each opened by `open` (which reads its tag): the fixtures of
/// driver replies read through it (item 225).
pub fn read_slots<'a, P, B: OpenBattery>(
    paths: &'a [P],
    open: impl Fn(&'a P) -> perfy_win::Result<Option<B>>,
) -> Vec<Slot> {
    read_listed(
        paths,
        |path| read_reopening(|| open(path), read_one).map_err(|e| e.to_string()),
        |listed| Err(truncated(listed)),
    )
}

/// One open battery: its information, or the driver's refusal as text (a refused query costs only its fields, item
/// 225), and its two strings. Another error of the information query is the interface's error, so the read opens
/// it again ([`read_reopening`]: a swapped battery has a new tag).
fn read_one<B: OpenBattery>(b: &B) -> perfy_win::Result<BatteryRead> {
    let info = match b.information() {
        Ok(info) => Ok(info),
        Err(e) if battery::refused(&e) => Err(e.to_string()),
        Err(e) => return Err(e),
    };
    Ok(BatteryRead {
        info,
        name: b.device_name().ok(),
        maker: b.maker().ok(),
    })
}

/// The `battery.error` of a listing of `listed` interfaces, more than [`MAX_BATTERIES`]: the ones past the bound are
/// not read, so no count is written unless a system battery was read (BC-2702, W2CR-F05).
pub fn truncated(listed: usize) -> String {
    format!("{listed} battery interfaces listed, the first {MAX_BATTERIES} read")
}

/// The battery facts of this PC, the read bounded by [`BATTERY_WAIT`] (`battery.error` = `timed out` beyond) in
/// the place of [`BATTERY_READS`] ([`STILL_WAITING`] while an earlier read holds it).
/// The presence of a system battery is the power manager's (`GetSystemPowerStatus` and `SystemBatteryState`, no
/// device access), read the way the `battery` source reads it.
pub fn batteries(facts: &mut Facts) {
    let present = crate::providers::battery::present(
        power::system_status().ok().as_ref(),
        battery::battery_state().ok().as_ref(),
    );
    batteries_with(facts, BATTERY_WAIT, present, read_batteries);
}

/// [`batteries`] with the presence, the read and its wait injected (tests: a read that blocks).
pub fn batteries_with(
    facts: &mut Facts,
    wait: Duration,
    present: Option<bool>,
    read: impl FnOnce() -> Result<Vec<Slot>, String> + Send + 'static,
) {
    let error = match super::wait_for(&BATTERY_READS, wait, read) {
        Ok(read) => return battery_items(facts, &read, present),
        Err(super::Waited::TimedOut) => "timed out".to_owned(),
        Err(super::Waited::Busy) => STILL_WAITING.to_owned(),
        Err(super::Waited::Thread(e)) => format!("read thread: {e}"),
    };
    facts.put("battery.error", &error);
    source_item(facts, present, false);
}

/// `system.lid` and `sleep.modern_standby` from the power capabilities, or `sleep.error`.
pub fn capability_items(facts: &mut Facts, read: &perfy_win::Result<Capabilities>) {
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    match read {
        Ok(c) => {
            facts.put("system.lid", yes_no(c.lid));
            facts.put("sleep.modern_standby", yes_no(c.modern_standby));
        }
        Err(e) => facts.put("sleep.error", &e.to_string()),
    }
}

/// The power capabilities of this PC (a power manager query, no device access).
pub fn power_capabilities(facts: &mut Facts) {
    capability_items(facts, &battery::capabilities());
}

#[cfg(test)]
#[path = "inventory_battery_tests.rs"]
mod tests;
