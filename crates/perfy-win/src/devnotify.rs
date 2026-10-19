//! Device-interface arrival and removal notifications without a window (`CM_Register_Notification`), for the
//! device classes the collector describes: display adapters (GPU), disks and network interfaces
//! (docs/design/sensors.md sections 12 and 14). Works non-elevated.
//!
//! Windows calls the callback on a thread pool thread; it must return quickly and must not unregister.
//! Registration reports only later changes, not the interfaces already present.

use crate::error::{Error, Result};
use std::sync::{Mutex, PoisonError};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL,
    CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
    CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_0, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
    CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::NetworkManagement::Ndis::GUID_DEVINTERFACE_NET;
use windows_sys::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;
use windows_sys::core::GUID;

/// `GUID_DEVINTERFACE_DISPLAY_ADAPTER` (ntddvdeo.h; in windows-sys behind the `Win32_Devices_Display` feature,
/// not enabled for this one constant).
const GUID_DEVINTERFACE_DISPLAY_ADAPTER: GUID =
    GUID::from_u128(0x5b45201d_f2f2_4f3b_85bb_30ff1f953599);

/// A device-interface class the collector follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClass {
    DisplayAdapter,
    Disk,
    Network,
}

impl DeviceClass {
    pub const ALL: [DeviceClass; 3] = [
        DeviceClass::DisplayAdapter,
        DeviceClass::Disk,
        DeviceClass::Network,
    ];

    fn guid(self) -> GUID {
        match self {
            DeviceClass::DisplayAdapter => GUID_DEVINTERFACE_DISPLAY_ADAPTER,
            DeviceClass::Disk => GUID_DEVINTERFACE_DISK,
            DeviceClass::Network => GUID_DEVINTERFACE_NET,
        }
    }
}

/// What happened to an interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceAction {
    Arrival,
    Removal,
}

/// The action of a `CM_NOTIFY_ACTION`, for interface arrivals and removals only.
pub fn action_for(action: CM_NOTIFY_ACTION) -> Option<DeviceAction> {
    match action {
        CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL => Some(DeviceAction::Arrival),
        CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL => Some(DeviceAction::Removal),
        _ => None,
    }
}

type Callback = Box<dyn Fn(DeviceClass, DeviceAction) + Send + Sync>;

/// The shared callback; dropped (set to `None`) at unregistration under the lock a running callback holds.
type Shared = Mutex<Option<Callback>>;

/// Context of one class registration. Leaked on purpose (a few bytes per registration), like the shared
/// callback, so that no callback can outlive its context.
struct ClassContext {
    class: DeviceClass,
    shared: &'static Shared,
}

unsafe extern "system" fn on_device(
    _notify: HCMNOTIFICATION,
    context: *const core::ffi::c_void,
    action: CM_NOTIFY_ACTION,
    _data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    // A panic must not unwind into Windows (it would abort the process).
    let _ = std::panic::catch_unwind(|| {
        let Some(action) = action_for(action) else {
            return;
        };
        // SAFETY: `context` is a leaked, never-freed `ClassContext` given at registration, valid for the
        // whole process lifetime.
        let ctx = unsafe { &*context.cast::<ClassContext>() };
        dispatch(ctx.shared, ctx.class, action);
    });
    ERROR_SUCCESS
}

/// Calls the shared callback, if any. A panic of the callback is caught inside the lock, so the mutex is
/// never poisoned and later notifications still reach the callback (SG1A-F12); a poisoned lock is used
/// anyway (the `Option` it guards is always valid).
fn dispatch(shared: &Shared, class: DeviceClass, action: DeviceAction) {
    let callback = shared.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = callback.as_ref() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(class, action)));
    }
}

/// Registrations for a set of classes; dropping it unregisters them and drops the callback. Never drop it
/// from inside its own callback: unregistration waits for running callbacks (agent review I-5).
pub struct DeviceInterfaceNotification {
    /// `HCMNOTIFICATION` handles.
    handles: Vec<isize>,
    shared: &'static Shared,
}

impl DeviceInterfaceNotification {
    /// Calls `callback` on every arrival and removal of an interface of `classes` until the returned value is
    /// dropped. Fails if any class cannot be registered (the others are then unregistered).
    pub fn register(
        classes: &[DeviceClass],
        callback: impl Fn(DeviceClass, DeviceAction) + Send + Sync + 'static,
    ) -> Result<DeviceInterfaceNotification> {
        let callback: Callback = Box::new(callback);
        let shared: &'static Shared = Box::leak(Box::new(Mutex::new(Some(callback))));
        let mut out = DeviceInterfaceNotification {
            handles: Vec::new(),
            shared,
        };
        for &class in classes {
            let context: &'static ClassContext =
                Box::leak(Box::new(ClassContext { class, shared }));
            let filter = CM_NOTIFY_FILTER {
                cbSize: u32::try_from(std::mem::size_of::<CM_NOTIFY_FILTER>()).unwrap_or(0),
                Flags: 0,
                FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
                Reserved: 0,
                u: CM_NOTIFY_FILTER_0 {
                    DeviceInterface: CM_NOTIFY_FILTER_0_0 {
                        ClassGuid: class.guid(),
                    },
                },
            };
            let mut handle: HCMNOTIFICATION = std::ptr::null_mut();
            // SAFETY: `filter` is a fully initialised CM_NOTIFY_FILTER with its size set and outlives the
            // call; the context is leaked, so it outlives every callback; the callback has the documented
            // signature and never unwinds; `handle` is a valid out pointer.
            let cr = unsafe {
                CM_Register_Notification(
                    &filter,
                    std::ptr::from_ref(context).cast(),
                    Some(on_device),
                    &mut handle,
                )
            };
            if cr != CR_SUCCESS {
                // `out` unregisters the classes already registered when dropped.
                return Err(Error::cr("CM_Register_Notification", cr));
            }
            out.handles.push(handle as isize);
        }
        Ok(out)
    }
}

impl Drop for DeviceInterfaceNotification {
    fn drop(&mut self) {
        for &handle in &self.handles {
            // SAFETY: each handle came from a successful registration and is unregistered once, here, never
            // from a callback (that could deadlock: unregistration waits for running callbacks).
            let _ = unsafe { CM_Unregister_Notification(handle as HCMNOTIFICATION) };
        }
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn only_interface_arrivals_and_removals_are_reported() {
        assert_eq!(action_for(0), Some(DeviceAction::Arrival));
        assert_eq!(action_for(1), Some(DeviceAction::Removal));
        // Query-remove, instance enumerated, started, removed.
        for other in [2, 5, 6, 7] {
            assert_eq!(action_for(other), None);
        }
    }

    #[test]
    fn the_display_adapter_guid_matches_the_windows_definition() {
        assert_eq!(
            format!("{:032x}", {
                let g = GUID_DEVINTERFACE_DISPLAY_ADAPTER;
                (u128::from(g.data1) << 96)
                    | (u128::from(g.data2) << 80)
                    | (u128::from(g.data3) << 64)
                    | u128::from(u64::from_be_bytes(g.data4))
            }),
            "5b45201df2f24f3b85bb30ff1f953599"
        );
    }

    /// Regression (SG1A-F12): a callback that panics once still gets the later notifications, and the lock
    /// is not poisoned.
    #[test]
    fn a_panicking_callback_does_not_stop_later_notifications() {
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = Arc::clone(&calls);
        let callback: Callback = Box::new(move |_, _| {
            if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                panic!("test callback panic");
            }
        });
        let shared: Shared = Mutex::new(Some(callback));
        let class = DeviceClass::ALL[0];
        dispatch(&shared, class, DeviceAction::Arrival);
        dispatch(&shared, class, DeviceAction::Removal);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(!shared.is_poisoned());
    }

    #[test]
    fn os_all_classes_register_without_a_window_and_unregistering_drops_the_callback() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&seen);
        let n = DeviceInterfaceNotification::register(&DeviceClass::ALL, move |class, action| {
            if let Ok(mut v) = held.lock() {
                v.push((class, action));
            }
        })
        .expect("registered non-elevated");
        assert_eq!(n.handles.len(), 3);
        assert_eq!(Arc::strong_count(&seen), 2);
        drop(n);
        assert_eq!(Arc::strong_count(&seen), 1, "the callback is gone");
    }
}
