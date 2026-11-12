//! `battery` source (LAP-04; docs/design/sensors.md section 18): the power source and the system batteries on the
//! system entity, every 5 s on a slow lane of its own (group 9).
//!
//! Each tick reads the power manager: `GetSystemPowerStatus` (AC line, charge percent) and
//! `CallNtPowerInformation(SystemBatteryState)` (presence, remaining energy, charge or discharge rate). The static
//! information of each battery (`IOCTL_BATTERY_QUERY_TAG` and `IOCTL_BATTERY_QUERY_INFORMATION` on the
//! `GUID_DEVICE_BATTERY` interfaces: capabilities, units, design and full-charge capacity, cycle count) is read in
//! `sample()`, so every battery query runs on this source's lane under its watchdog (N4-WIN-09: a battery query is
//! synchronous and has no timeout): at the first tick with a battery, after `Resume` and `DeviceChange`, when the
//! battery set changes (presence, or the composite `MaxCapacity`), every [`STATIC_TICKS`] ticks, and
//! [`STATIC_RETRY_TICKS`] ticks after a read with an error. Each read opens the interfaces again, so it reads the
//! tag of the battery in each slot again; a query that fails after the open is tried once on a new open
//! ([`read_reopening`]): a battery swapped since the open has a new tag, and a query with the old one fails.
//!
//! Series, only while a system battery is present (`BatteryPresent`, or a battery flag other than 128 and 255;
//! LAP-T6), so a desktop describes none and reports the source absent (`NotPresent`) at every tick, as `wi-fi` does
//! without Wi-Fi: `power.ac`, `battery.charge`; `battery.energy` and `battery.rate`, unless a system battery
//! reports relative units (LAP-T7); `battery.capacity.full` and `battery.capacity.design` (sums over the system
//! batteries) when their static information was read in mWh; `battery.cycles` with exactly one system battery. A
//! change of that set (a battery that appears or disappears, other units, static information read or lost) is
//! described again before the next tick (`description_changed`); the tick that sees it writes nothing. Until a
//! static read succeeds, the energy and the rate are described and the composite state is read in mWh and mW: its
//! `Rate` is documented in mW, its `RemainingCapacity` has no documented unit (mWh assumed; a battery in relative
//! units would give relative numbers there, *unverified*; N4-W2C-05, DEC-164).
//!
//! Values (DEC-125): sentinels are left absent without a flag: a charge of 255 %, an AC line status of 255, the
//! remaining energy `BATTERY_UNKNOWN_CAPACITY`, the rate `BATTERY_UNKNOWN_RATE`, a design or full-charge capacity of
//! 0 (*inferred*: drivers report 0 when the firmware gives none; N4-WIN-07, to confirm with a tester's laptop) or
//! `BATTERY_UNKNOWN_CAPACITY`, a cycle count of 0 (documented: "If the battery does not support a cycle counter,
//! this member is zero", `BATTERY_INFORMATION`; N4-W2C-11). A remaining energy of 0 while a battery is present is
//! written as 0 J: a drained battery (N4-WIN-07). Every other value is written as read, so the catalogue's ranges
//! flag the implausible ones. The rate is signed by the charging flags (`perfy_win::battery::BatteryState::rate_mw`).
//!
//! One failure, one source (AGENTS.md section 15): the power status and the composite state are read independently.
//! A composite state that fails (a BOOLEAN byte other than 0 or 1 is refused by its decoder, N4-WIN-06) leaves the
//! energy and the rate as source errors and keeps the AC line and the charge; a power status that fails keeps the
//! composite's values and takes the AC line from it; both failing make the tick `Transient` (Degraded). A static
//! read that fails keeps the information read before. The factory never fails.
//!
//! Per-field degradation (item 225, BC-2940): a `BatteryInformation` query the driver refuses
//! (`perfy_win::battery::refused`: invalid function, not supported, invalid parameter or buffer size, another reply
//! layout) is not a read error: the battery is counted as unreported ([`Statics::unreported`]), no capacity or cycle
//! count is described (a sum without it would be wrong), the static read is accepted and read again 10 minutes later,
//! and every series of the power manager keeps its values. The power manager is the path of the charge, energy and
//! rate on every PC; the battery driver adds only the capacities and the cycles, and the inventory says which of the
//! two answered (`battery.source`).
//!
//! Read-only: battery handles are opened `GENERIC_READ`, and the requests name only the information levels
//! `perfy_win::battery` allows (never the serial number, the unique ID or the manufacture date).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::ReasonCode;
use perfy_win::Error;
use perfy_win::battery::{self, BatteryState, Info};
use perfy_win::power::{self, SystemStatus};

/// Source name of the battery series.
pub const SOURCE: &str = "battery";
/// The sampling period: 5 s, on a slow lane of its own (group 9; `perfy_model::metrics::SLOW_SOURCES`).
pub const PERIOD_US: i64 = 5_000_000;
/// Ticks between two reads of the static information while a battery is present (10 min).
pub const STATIC_TICKS: u32 = 120;
/// Ticks before a static read that had an error is tried again (1 min).
pub const STATIC_RETRY_TICKS: u32 = 12;
/// Most battery interfaces read (a laptop has one or two; a PC with UPSes a few).
pub const MAX_BATTERIES: usize = 8;
/// `BATTERY_UNKNOWN_CAPACITY` (poclass.h): the remaining energy is not known.
const UNKNOWN_CAPACITY: u32 = u32::MAX;
/// mWh to J.
const J_PER_MWH: f64 = 3.6;

/// The OS calls of [`BatteryProvider`]: Windows ([`WindowsBattery`]), or a script in tests.
pub trait BatteryOs: Send {
    /// `GetSystemPowerStatus`.
    fn status(&mut self) -> Result<SystemStatus, Error>;
    /// `CallNtPowerInformation(SystemBatteryState)`.
    fn state(&mut self) -> Result<BatteryState, Error>;
    /// The static information of each battery interface (at most [`MAX_BATTERIES`]): `Ok(None)` for a slot without
    /// a battery, `Err` for an interface that could not be opened or read, and one `Err` more when more interfaces
    /// were listed than read ([`read_listed`]); the outer `Err` when the interfaces could not be listed.
    fn statics(&mut self) -> Result<Vec<Result<Option<Info>, Error>>, Error>;
}

/// One open battery as the reads see it: `perfy_win::battery::Battery` on Windows, a fixture's battery in tests
/// (`fixtures`, item 225), so that the reads below run on recorded driver replies.
pub trait OpenBattery {
    /// `BatteryInformation`.
    fn information(&self) -> Result<Info, Error>;
    /// `BatteryDeviceName`.
    fn device_name(&self) -> Result<String, Error>;
    /// `BatteryManufactureName`.
    fn maker(&self) -> Result<String, Error>;
}

impl OpenBattery for battery::Battery {
    fn information(&self) -> Result<Info, Error> {
        battery::Battery::information(self)
    }

    fn device_name(&self) -> Result<String, Error> {
        battery::Battery::device_name(self)
    }

    fn maker(&self) -> Result<String, Error> {
        battery::Battery::maker(self)
    }
}

/// `read` from the battery that `open` opens, which reads the tag of the battery in the slot (`Ok(None)`: no
/// battery). A read that fails after the open is tried once more on a new open, whose tag query reads the tag
/// again (N4-WIN-09: a battery swapped since the open has a new tag, and a query with the old one is an error); a
/// second failure is the interface's error. The provider and the inventory read their batteries through it.
pub fn read_reopening<B, T>(
    mut open: impl FnMut() -> Result<Option<B>, Error>,
    read: impl Fn(&B) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    let Some(battery) = open()? else {
        return Ok(None);
    };
    let first = read(&battery);
    drop(battery);
    match first {
        Ok(v) => Ok(Some(v)),
        Err(_) => match open()? {
            None => Ok(None),
            Some(battery) => read(&battery).map(Some),
        },
    }
}

/// The first [`MAX_BATTERIES`] of the listed battery interfaces `paths`, each read with `read`, then `over(listed)`
/// when the listing holds more (W2CR-F05): an interface past the bound may be the system battery, so a listing cut
/// short reads as incomplete (one error among the slots: no count of 0, no accepted static read), never as complete.
/// The provider and the inventory list their batteries through it.
pub fn read_listed<'a, P, T>(
    paths: &'a [P],
    read: impl FnMut(&'a P) -> T,
    over: impl FnOnce(usize) -> T,
) -> Vec<T> {
    let mut slots: Vec<T> = paths.iter().take(MAX_BATTERIES).map(read).collect();
    if paths.len() > MAX_BATTERIES {
        slots.push(over(paths.len()));
    }
    slots
}

/// The static information of each listed battery interface: [`read_listed`] over `paths`, each one opened by `open`
/// (which reads the tag of its battery) and read with [`read_reopening`]. [`WindowsBattery`] and the fixtures read
/// through it.
pub fn read_infos<'a, P, B: OpenBattery>(
    paths: &'a [P],
    open: impl Fn(&'a P) -> Result<Option<B>, Error>,
) -> Vec<Result<Option<Info>, Error>> {
    read_listed(
        paths,
        |path| read_reopening(|| open(path), B::information),
        |_| {
            Err(Error::Unsupported {
                api: "battery interfaces",
                what: "a listing longer than the interfaces read",
            })
        },
    )
}

/// This PC's power manager and battery class driver.
#[derive(Debug, Default)]
pub struct WindowsBattery;

impl BatteryOs for WindowsBattery {
    fn status(&mut self) -> Result<SystemStatus, Error> {
        power::system_status()
    }

    fn state(&mut self) -> Result<BatteryState, Error> {
        battery::battery_state()
    }

    fn statics(&mut self) -> Result<Vec<Result<Option<Info>, Error>>, Error> {
        Ok(read_infos(&battery::interface_paths()?, |path| {
            battery::Battery::open(path)
        }))
    }
}

/// What the static information of the batteries says (laptop.md section 5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Statics {
    /// System batteries with a tag (`BATTERY_SYSTEM_BATTERY`).
    pub system: usize,
    /// A system battery reports relative units, not mWh.
    pub relative: bool,
    /// A system battery is short-term (a UPS).
    pub ups: bool,
    /// Design capacity, the sum over the system batteries in mWh; `None` when one has none (or units are relative).
    pub design_mwh: Option<u64>,
    /// Full-charge capacity, the same way.
    pub full_mwh: Option<u64>,
    /// The cycle count of the one system battery; `None` with none or several batteries, or a count of 0.
    pub cycles: Option<u32>,
    /// Batteries whose driver refused their information (`perfy_win::battery::refused`; item 225): their kind and
    /// capacities are not known, so no sum and no cycle count is given while one is.
    pub unreported: usize,
    /// Interfaces whose information could not be read (a refusal is not counted here).
    pub errors: usize,
}

/// The sum of `values`, or `None` when one is `None` (or the sum overflows) or there is none.
fn sum(values: impl Iterator<Item = Option<u32>>) -> Option<u64> {
    let mut total = 0u64;
    let mut any = false;
    for v in values {
        total = total.checked_add(u64::from(v?))?;
        any = true;
    }
    any.then_some(total)
}

/// Summarises one static read (the result of [`BatteryOs::statics`] per interface).
pub fn statics(read: &[Result<Option<Info>, Error>]) -> Statics {
    let system: Vec<&Info> = read
        .iter()
        .filter_map(|r| r.as_ref().ok().and_then(Option::as_ref))
        .filter(|i| i.system())
        .collect();
    let relative = system.iter().any(|i| i.relative());
    let unreported = read
        .iter()
        .filter(|r| r.as_ref().is_err_and(battery::refused))
        .count();
    let complete = !relative && unreported == 0;
    Statics {
        system: system.len(),
        relative,
        ups: system.iter().any(|i| i.short_term()),
        design_mwh: sum(system.iter().map(|i| i.designed_mwh())).filter(|_| complete),
        full_mwh: sum(system.iter().map(|i| i.full_mwh())).filter(|_| complete),
        cycles: match (system.as_slice(), unreported) {
            ([one], 0) => one.cycle_count(),
            _ => None,
        },
        unreported,
        errors: read
            .iter()
            .filter(|r| r.as_ref().is_err_and(|e| !battery::refused(e)))
            .count(),
    }
}

/// The battery series of one state of the PC, in their local index order.
pub fn series(present: bool, statics: Option<&Statics>) -> Vec<&'static str> {
    if !present {
        return Vec::new();
    }
    let mut m = vec!["power.ac", "battery.charge"];
    let relative = statics.is_some_and(|s| s.relative);
    if !relative {
        m.extend(["battery.energy", "battery.rate"]);
    }
    if let Some(s) = statics.filter(|s| s.system > 0 && !s.relative && s.unreported == 0) {
        m.extend(["battery.capacity.full", "battery.capacity.design"]);
        if s.system == 1 {
            m.push("battery.cycles");
        }
    }
    m
}

/// Whether a system battery is present: the composite state says so, or the battery flag is known and is not
/// "no system battery"; `None` when neither read answers.
pub fn present(status: Option<&SystemStatus>, state: Option<&BatteryState>) -> Option<bool> {
    let by_flag = status
        .filter(|s| s.battery_flag_known())
        .map(|s| !s.no_system_battery());
    match (state.map(|s| s.present), by_flag) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), _) | (None, Some(false)) => Some(false),
        (None, None) => None,
    }
}

/// The description of a battery series on the system entity, from the metric catalogue; `None` when the catalogue
/// has no valid row for it (a programming error, which the tests rule out for the seven series).
pub type Catalogue = fn(&str) -> Option<SeriesDesc>;

/// The metric catalogue's description of `metric` for this source.
fn catalogue(metric: &str) -> Option<SeriesDesc> {
    perfy_model::metrics::desc(metric, EntityKey::system(), SOURCE).ok()
}

/// The `battery` provider.
pub struct BatteryProvider {
    os: Box<dyn BatteryOs>,
    catalogue: Catalogue,
    /// The series the last state called for ([`series`]), in order.
    wanted: Vec<&'static str>,
    /// The described series: those of `wanted` that the catalogue describes, with their description. Their
    /// position here is their local index, in `describe()` and in the values of a tick alike, so a series without a
    /// description is left out of both and never takes the place of the next one (N4-W2C-06).
    described: Vec<(&'static str, SeriesDesc)>,
    /// Whether a system battery was present at the last tick that could tell.
    present: bool,
    /// The last static information read without an error (`None`: not read since the battery appeared).
    statics: Option<Statics>,
    /// Ticks until the next static read (0: due at the next tick with a battery).
    static_in: u32,
    /// The composite `MaxCapacity` of the last tick (a change reads the static information again).
    max_capacity: Option<u32>,
    changed: bool,
}

impl BatteryProvider {
    pub fn with_os(os: Box<dyn BatteryOs>) -> BatteryProvider {
        BatteryProvider::with_catalogue(os, catalogue)
    }

    /// [`BatteryProvider::with_os`] with the catalogue's descriptions injected (tests: a missing row).
    pub fn with_catalogue(os: Box<dyn BatteryOs>, catalogue: Catalogue) -> BatteryProvider {
        BatteryProvider {
            os,
            catalogue,
            wanted: Vec::new(),
            described: Vec::new(),
            present: false,
            statics: None,
            static_in: 0,
            max_capacity: None,
            changed: false,
        }
    }

    /// The static information read last ([`Statics`]), for tests and diagnostics.
    pub fn statics(&self) -> Option<&Statics> {
        self.statics.as_ref()
    }

    /// Reads the static information when it is due (on this lane, under its watchdog).
    fn read_statics(&mut self) {
        if self.static_in > 0 {
            self.static_in = self.static_in.saturating_sub(1);
            return;
        }
        match self.os.statics() {
            Ok(read) => {
                let s = statics(&read);
                if s.errors == 0 {
                    self.statics = Some(s);
                    self.static_in = STATIC_TICKS.saturating_sub(1);
                } else {
                    self.static_in = STATIC_RETRY_TICKS.saturating_sub(1);
                }
            }
            Err(_) => self.static_in = STATIC_RETRY_TICKS.saturating_sub(1),
        }
    }

    fn index(&self, metric: &str) -> Option<usize> {
        self.described.iter().position(|(m, _)| *m == metric)
    }

    /// Writes `value` into `metric` when it is described.
    fn put(&self, out: &mut FrameWriter, metric: &str, value: Value) {
        let Some(i) = self.index(metric) else {
            return;
        };
        match value {
            Value::Read(v) => out.put(i, v),
            Value::Unknown => out.invalid(i, SampleFlags::NONE),
            Value::Failed => out.invalid(i, SampleFlags::SOURCE_ERROR),
        }
    }
}

/// One series' value of a tick.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Value {
    Read(f64),
    /// A sentinel ("unknown"): no value and no flag (DEC-125).
    Unknown,
    /// The read failed: a source error.
    Failed,
}

impl Value {
    /// `v` from a read that answered, else a failed read.
    fn of(answered: bool, v: Option<f64>) -> Value {
        match (answered, v) {
            (false, _) => Value::Failed,
            (true, Some(v)) => Value::Read(v),
            (true, None) => Value::Unknown,
        }
    }
}

impl Provider for BatteryProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.described.iter().map(|(_, d)| d.clone()).collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: PERIOD_US,
            lane: Lane::Slow,
        }
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let status = self.os.status();
        let state = self.os.state();
        if let (Err(a), Err(b)) = (&status, &state) {
            return Err(ProviderError::Transient(format!(
                "power status: {a}; battery state: {b}"
            )));
        }
        let (status, state) = (status.ok(), state.ok());
        let present = present(status.as_ref(), state.as_ref()).unwrap_or(self.present);
        if present != self.present {
            self.present = present;
            self.statics = None;
            self.static_in = 0;
            self.max_capacity = None;
        }
        if !present {
            if !self.wanted.is_empty() {
                self.wanted.clear();
                self.described.clear();
                self.changed = true;
            }
            return Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                detail: "no system battery".to_owned(),
            });
        }
        let max = state.as_ref().map(|s| s.max_capacity);
        if max.is_some() && self.max_capacity.is_some() && max != self.max_capacity {
            self.static_in = 0;
        }
        if max.is_some() {
            self.max_capacity = max;
        }
        self.read_statics();
        let wanted = series(true, self.statics.as_ref());
        if wanted != self.wanted {
            self.described = wanted
                .iter()
                .filter_map(|m| (self.catalogue)(m).map(|d| (*m, d)))
                .collect();
            self.wanted = wanted;
            self.changed = true;
            return Ok(());
        }
        // The AC line from the power status, else from the composite state (one failure, one value).
        let ac = status
            .as_ref()
            .and_then(SystemStatus::ac)
            .or_else(|| state.as_ref().map(|s| s.ac_on_line))
            .map(|on| if on { 1.0 } else { 0.0 });
        self.put(
            out,
            "power.ac",
            Value::of(status.is_some() || state.is_some(), ac),
        );
        let charge = status
            .as_ref()
            .and_then(SystemStatus::percent)
            .map(|p| f64::from(p) / 100.0);
        self.put(out, "battery.charge", Value::of(status.is_some(), charge));
        // N4-WIN-07: 0 mWh while a battery is present is a drained battery, written as 0 J. `RemainingCapacity` is
        // taken in mWh, an assumed unit (N4-W2C-05): its documentation gives none.
        let energy = state
            .as_ref()
            .and_then(|s| (s.remaining != UNKNOWN_CAPACITY).then_some(s.remaining))
            .map(|mwh| f64::from(mwh) * J_PER_MWH);
        self.put(out, "battery.energy", Value::of(state.is_some(), energy));
        let rate = state
            .as_ref()
            .and_then(BatteryState::rate_mw)
            .map(|mw| f64::from(mw) / 1000.0);
        self.put(out, "battery.rate", Value::of(state.is_some(), rate));
        // u64 to f64: exact below 2^53 mWh, far above any battery.
        #[allow(clippy::cast_precision_loss)]
        let joules = |v: Option<u64>| v.map(|mwh| mwh as f64 * J_PER_MWH);
        let s = self.statics.unwrap_or_default();
        self.put(
            out,
            "battery.capacity.full",
            Value::of(true, joules(s.full_mwh)),
        );
        self.put(
            out,
            "battery.capacity.design",
            Value::of(true, joules(s.design_mwh)),
        );
        self.put(
            out,
            "battery.cycles",
            Value::of(true, s.cycles.map(f64::from)),
        );
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume | RuntimeEvent::DeviceChange) {
            self.static_in = 0;
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// Builds the `battery` provider on this PC's power manager and battery class driver; it never fails (a PC
/// without a battery gets the source's `NotPresent` status).
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(BatteryProvider::with_os(Box::new(WindowsBattery))))
}

#[cfg(test)]
#[path = "battery_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "battery_fixtures.rs"]
pub(crate) mod fixtures;

#[cfg(test)]
#[path = "battery_behaviour_tests.rs"]
mod behaviour_tests;
