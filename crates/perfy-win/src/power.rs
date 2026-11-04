//! Effective power mode (`PowerRegisterForEffectivePowerModeNotifications`, version 2): Windows calls
//! back once with the current mode right after registration, then on every change
//! (docs/design/sensors.md sections 3.2 and 12). [`ModeWatch`] keeps one registration for its owner's life
//! (the collector's `power` source, LAP-01); [`effective_power_mode`] is the one-shot read of the probe. The
//! active power scheme (`PowerGetActiveScheme`, read only). The power source, the charge of the system
//! batteries and Energy saver (`GetSystemPowerStatus`, [`system_status`]); whether the PC runs on battery
//! pauses the relabel (RELABEL). The battery state and the battery class are in [`crate::battery`].

use crate::bytes::guid_to_u128;
use crate::error::{Error, Result};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Power::{
    EFFECTIVE_POWER_MODE, EFFECTIVE_POWER_MODE_V2, GetSystemPowerStatus, PowerGetActiveScheme,
    PowerRegisterForEffectivePowerModeNotifications,
    PowerUnregisterFromEffectivePowerModeNotifications, SYSTEM_POWER_STATUS,
};
use windows_sys::core::GUID;

/// The GUID of the active power scheme, as one 128-bit value in the order of its text form.
pub fn active_scheme() -> Result<u128> {
    let mut guid: *mut GUID = std::ptr::null_mut();
    // SAFETY: a null root key selects the default power policy store; `guid` is a valid out pointer.
    let status = unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut guid) };
    if status != 0 {
        return Err(Error::win32("PowerGetActiveScheme", status));
    }
    if guid.is_null() {
        return Err(Error::Malformed {
            api: "PowerGetActiveScheme",
            what: "no scheme returned",
        });
    }
    // SAFETY: on success `guid` points to a GUID that PowerGetActiveScheme allocated with LocalAlloc.
    let value = guid_to_u128(unsafe { &*guid });
    // SAFETY: the buffer came from PowerGetActiveScheme, which documents LocalFree; it is freed once, here.
    unsafe { LocalFree(guid.cast()) };
    Ok(value)
}

/// A GUID value in its lower-case text form without braces (`381b4222-f694-41f0-9685-ff5bb260df2e`).
pub fn guid_text(v: u128) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        v >> 96,
        (v >> 80) & 0xFFFF,
        (v >> 64) & 0xFFFF,
        (v >> 48) & 0xFFFF,
        v & 0xFFFF_FFFF_FFFF
    )
}

/// Name of an `EFFECTIVE_POWER_MODE` value.
pub fn mode_name(mode: i32) -> &'static str {
    match mode {
        0 => "BatterySaver",
        1 => "BetterBattery",
        2 => "Balanced",
        3 => "HighPerformance",
        4 => "MaxPerformance",
        5 => "GameMode",
        6 => "MixedReality",
        _ => "Unknown",
    }
}

/// Where the callback stores the first mode it receives.
struct Slot {
    mode: Mutex<Option<i32>>,
    ready: Condvar,
}

unsafe extern "system" fn on_mode(mode: EFFECTIVE_POWER_MODE, context: *const core::ffi::c_void) {
    // A panic must not unwind into Windows (it would abort the process).
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `context` is the leaked, never-freed `Slot` passed at registration, so it is valid for
        // the whole process lifetime.
        let slot = unsafe { &*context.cast::<Slot>() };
        if let Ok(mut m) = slot.mode.lock() {
            if m.is_none() {
                *m = Some(mode);
            }
            slot.ready.notify_all();
        }
    });
}

/// Registers, waits up to `timeout` for the first callback, unregisters and returns the mode.
///
/// The callback context (a few bytes) is leaked on purpose: the documentation does not state that
/// unregistration waits for a callback that is already running, so freeing it could race.
pub fn effective_power_mode(timeout: Duration) -> Result<i32> {
    let slot: &'static Slot = Box::leak(Box::new(Slot {
        mode: Mutex::new(None),
        ready: Condvar::new(),
    }));
    let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: the callback has the documented signature and never unwinds; the context outlives every
    // possible callback (leaked); `handle` is a valid out pointer.
    let hr = unsafe {
        PowerRegisterForEffectivePowerModeNotifications(
            EFFECTIVE_POWER_MODE_V2,
            Some(on_mode),
            std::ptr::from_ref(slot).cast(),
            &mut handle,
        )
    };
    if hr < 0 {
        return Err(Error::hr(
            "PowerRegisterForEffectivePowerModeNotifications",
            hr,
        ));
    }
    let result = match slot.mode.lock() {
        Ok(guard) => match slot
            .ready
            .wait_timeout_while(guard, timeout, |m| m.is_none())
        {
            Ok((m, _)) => m.ok_or(Error::Timeout {
                api: "PowerRegisterForEffectivePowerModeNotifications",
            }),
            Err(_) => Err(Error::Timeout {
                api: "PowerRegisterForEffectivePowerModeNotifications",
            }),
        },
        Err(_) => Err(Error::Timeout {
            api: "PowerRegisterForEffectivePowerModeNotifications",
        }),
    };
    // SAFETY: `handle` came from the successful registration above and is unregistered once.
    let hr = unsafe { PowerUnregisterFromEffectivePowerModeNotifications(handle) };
    if hr < 0 && result.is_ok() {
        return Err(Error::hr(
            "PowerUnregisterFromEffectivePowerModeNotifications",
            hr,
        ));
    }
    result
}

/// The value of a [`ModeWatch`] before its first callback (Windows' modes are 0 to 6).
const NO_MODE: i32 = i32::MIN;

unsafe extern "system" fn on_latest(mode: EFFECTIVE_POWER_MODE, context: *const core::ffi::c_void) {
    // A panic must not unwind into Windows (it would abort the process).
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `context` is the leaked, never-freed `AtomicI32` passed at registration in `ModeWatch::start`,
        // so it is valid for the whole process lifetime, also after the watch is dropped.
        let latest = unsafe { &*context.cast::<AtomicI32>() };
        latest.store(mode, Ordering::Release);
    });
}

/// One effective-power-mode registration kept until drop; the callback stores each mode Windows sends (the
/// current one right after registration, then every change) and [`ModeWatch::latest`] reads the last one.
///
/// The registration handle is kept as an address (`usize`), so the type is `Send` and `Sync` without an
/// `unsafe impl`. The callback's `AtomicI32` (4 bytes) is leaked on purpose, once per watch, as
/// [`effective_power_mode`] leaks its slot: the documentation does not state that unregistration waits for a
/// callback that is already running, so freeing it could race.
#[derive(Debug)]
pub struct ModeWatch {
    handle: usize,
    latest: &'static AtomicI32,
}

impl ModeWatch {
    /// Registers for effective-power-mode notifications (version 2). Returns as soon as Windows accepts the
    /// registration; the first mode arrives on a Windows thread shortly after (1.9 ms here, laptop.md section 3).
    pub fn start() -> Result<ModeWatch> {
        let latest: &'static AtomicI32 = Box::leak(Box::new(AtomicI32::new(NO_MODE)));
        let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the callback has the documented signature and never unwinds; its context is a leaked
        // `AtomicI32` that outlives every possible callback; `handle` is a valid out pointer.
        let hr = unsafe {
            PowerRegisterForEffectivePowerModeNotifications(
                EFFECTIVE_POWER_MODE_V2,
                Some(on_latest),
                std::ptr::from_ref(latest).cast(),
                &mut handle,
            )
        };
        if hr < 0 {
            return Err(Error::hr(
                "PowerRegisterForEffectivePowerModeNotifications",
                hr,
            ));
        }
        if handle.is_null() {
            return Err(Error::Malformed {
                api: "PowerRegisterForEffectivePowerModeNotifications",
                what: "no registration handle returned",
            });
        }
        Ok(ModeWatch {
            handle: handle.expose_provenance(),
            latest,
        })
    }

    /// The last mode Windows sent (`EFFECTIVE_POWER_MODE`, see [`mode_name`]); `None` before the first callback.
    pub fn latest(&self) -> Option<i32> {
        let mode = self.latest.load(Ordering::Acquire);
        (mode != NO_MODE).then_some(mode)
    }
}

impl Drop for ModeWatch {
    fn drop(&mut self) {
        let handle = std::ptr::with_exposed_provenance_mut::<core::ffi::c_void>(self.handle);
        // SAFETY: `handle` is the registration handle returned by the successful registration in `start`
        // (exposed there), unregistered once, here. A failure cannot be reported from drop and is ignored.
        let _ = unsafe { PowerUnregisterFromEffectivePowerModeNotifications(handle) };
    }
}

/// `GetSystemPowerStatus`, as returned (`SYSTEM_POWER_STATUS` has no BOOLEAN field, so it is read directly). The
/// accessors apply the documented sentinels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemStatus {
    /// `ACLineStatus`: 0 offline (on battery), 1 online (AC), 255 unknown.
    pub ac_line: u8,
    /// `BatteryFlag` bits: 1 high, 2 low, 4 critical, 8 charging, 128 no system battery; 255 unknown status.
    pub battery_flag: u8,
    /// `BatteryLifePercent`: 0 to 100, 255 unknown.
    pub life_percent: u8,
    /// `SystemStatusFlag`: 1 while battery saver (Energy saver) is on, 0 otherwise.
    pub saver: u8,
}

impl SystemStatus {
    /// `Some(true)` on AC power, `Some(false)` on battery, `None` unknown (255, or a value Windows does not
    /// document).
    pub fn ac(&self) -> Option<bool> {
        ac_line_on_battery(self.ac_line).map(|on_battery| !on_battery)
    }

    /// The battery flag says "no system battery" (128; 255, which also has that bit, means unknown instead).
    pub fn no_system_battery(&self) -> bool {
        self.battery_flag != 255 && self.battery_flag & 128 != 0
    }

    /// The battery flag is known (not 255).
    pub fn battery_flag_known(&self) -> bool {
        self.battery_flag != 255
    }

    /// The charge of the system batteries in percent; `None` for 255 (unknown). Other values, 101 to 254
    /// included, are returned as read for the caller's range checks.
    pub fn percent(&self) -> Option<u8> {
        (self.life_percent != 255).then_some(self.life_percent)
    }

    /// `Some(true)` while Energy saver is on, `Some(false)` off, `None` for an undocumented value.
    pub fn saver_on(&self) -> Option<bool> {
        match self.saver {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

/// The power source, the charge of the system batteries and Energy saver (`GetSystemPowerStatus`; no privilege
/// needed).
pub fn system_status() -> Result<SystemStatus> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid, writable SYSTEM_POWER_STATUS (integer fields only, every bit pattern valid)
    // for the duration of the call.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return Err(Error::last("GetSystemPowerStatus"));
    }
    Ok(SystemStatus {
        ac_line: status.ACLineStatus,
        battery_flag: status.BatteryFlag,
        life_percent: status.BatteryLifePercent,
        saver: status.SystemStatusFlag,
    })
}

/// Whether the PC runs on battery, from `GetSystemPowerStatus`'s AC line status: `Some(true)` offline (on
/// battery), `Some(false)` online, `None` unknown (255, or a value Windows does not document).
pub fn on_battery() -> Result<Option<bool>> {
    Ok(ac_line_on_battery(system_status()?.ac_line))
}

/// The meaning of an `ACLineStatus` value (0 offline, 1 online, 255 unknown).
fn ac_line_on_battery(status: u8) -> Option<bool> {
    match status {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_ac_line_status_says_whether_the_pc_runs_on_battery() {
        assert_eq!(ac_line_on_battery(0), Some(true));
        assert_eq!(ac_line_on_battery(1), Some(false));
        assert_eq!(ac_line_on_battery(255), None);
        assert_eq!(ac_line_on_battery(7), None);
    }

    #[test]
    fn os_the_power_status_is_readable_without_privileges() {
        assert!(on_battery().is_ok());
        assert!(system_status().is_ok());
    }

    fn status(ac_line: u8, battery_flag: u8, life_percent: u8, saver: u8) -> SystemStatus {
        SystemStatus {
            ac_line,
            battery_flag,
            life_percent,
            saver,
        }
    }

    /// This desktop's answer (laptop.md section 3): AC online, flag 128, percent 255, saver 0.
    #[test]
    fn the_desktop_status_is_on_ac_power_without_a_system_battery() {
        let s = status(1, 128, 255, 0);
        assert_eq!(s.ac(), Some(true));
        assert!(s.no_system_battery() && s.battery_flag_known());
        assert_eq!(s.percent(), None);
        assert_eq!(s.saver_on(), Some(false));
    }

    #[test]
    fn the_status_sentinels_and_flags_follow_the_documentation() {
        let laptop = status(0, 8 | 1, 64, 1);
        assert_eq!(laptop.ac(), Some(false), "offline: on battery");
        assert!(!laptop.no_system_battery());
        assert_eq!(laptop.percent(), Some(64));
        assert_eq!(laptop.saver_on(), Some(true));
        let unknown = status(255, 255, 255, 7);
        assert_eq!(unknown.ac(), None);
        assert!(
            !unknown.no_system_battery(),
            "255 is unknown, not 'no battery'"
        );
        assert!(!unknown.battery_flag_known());
        assert_eq!(unknown.saver_on(), None);
        assert_eq!(
            status(9, 0, 180, 0).ac(),
            None,
            "undocumented AC line value"
        );
        assert_eq!(
            status(1, 0, 180, 0).percent(),
            Some(180),
            "garbage kept for the range"
        );
        assert!(status(1, 0x80 | 0x08, 0, 0).no_system_battery());
    }

    #[test]
    fn os_a_mode_watch_gets_a_mode_and_a_second_watch_works_after_the_first_is_dropped() {
        for round in 0..2 {
            let watch = ModeWatch::start().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mode = loop {
                if let Some(m) = watch.latest() {
                    break m;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "no mode within 5 s (round {round})"
                );
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_ne!(mode_name(mode), "Unknown", "round {round}: {mode}");
            drop(watch);
        }
    }

    #[test]
    fn mode_watches_are_send_and_sync() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<ModeWatch>();
    }

    #[test]
    fn mode_names() {
        assert_eq!(mode_name(2), "Balanced");
        assert_eq!(mode_name(5), "GameMode");
        assert_eq!(mode_name(-1), "Unknown");
    }

    #[test]
    fn guids_are_written_in_their_text_form() {
        assert_eq!(
            guid_text(0x381b4222_f694_41f0_9685_ff5bb260df2e),
            "381b4222-f694-41f0-9685-ff5bb260df2e"
        );
        assert_eq!(guid_text(1), "00000000-0000-0000-0000-000000000001");
        let g = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
        assert_eq!(
            guid_text(guid_to_u128(&g)),
            "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"
        );
    }

    #[test]
    fn os_active_power_scheme_is_readable_without_privileges() {
        let g = active_scheme().unwrap();
        assert_ne!(g, 0);
        assert_eq!(guid_text(g).len(), 36);
    }

    #[test]
    fn os_effective_power_mode_arrives_in_the_user_session() {
        let mode = effective_power_mode(Duration::from_secs(5)).unwrap();
        assert_ne!(mode_name(mode), "Unknown");
    }
}
