//! Effective power mode (`PowerRegisterForEffectivePowerModeNotifications`, version 2): Windows calls
//! back once with the current mode right after registration, then on every change
//! (docs/design/sensors.md sections 3.2 and 12). The active power scheme (`PowerGetActiveScheme`, read
//! only). Whether the PC runs on battery (`GetSystemPowerStatus`), which pauses the relabel (RELABEL).

use crate::bytes::guid_to_u128;
use crate::error::{Error, Result};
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

/// Whether the PC runs on battery, from `GetSystemPowerStatus`'s AC line status: `Some(true)` offline (on
/// battery), `Some(false)` online, `None` unknown (255, or a value Windows does not document).
pub fn on_battery() -> Result<Option<bool>> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid, writable SYSTEM_POWER_STATUS for the duration of the call.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return Err(Error::last("GetSystemPowerStatus"));
    }
    Ok(ac_line_on_battery(status.ACLineStatus))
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
