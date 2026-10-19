//! Suspend and resume notifications without a window (`PowerRegisterSuspendResumeNotification` with
//! `DEVICE_NOTIFY_CALLBACK`), for the console host (docs/design/architecture.md section 5; the service gets
//! the same events as `SERVICE_CONTROL_POWEREVENT`). Works non-elevated.
//!
//! Windows calls the callback on a thread of its own. `PBT_APMSUSPEND` gives about 2 s to prepare (a callback
//! may block that long, for example to flush the writer); `PBT_APMRESUMEAUTOMATIC` comes on every resume. The
//! other power broadcasts are ignored (`PBT_APMRESUMESUSPEND` would repeat the resume when a user is present).

use crate::error::{Error, Result};
use std::sync::{Mutex, PoisonError};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
    PowerUnregisterSuspendResumeNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};

/// A power transition the collector reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerEvent {
    /// The system is about to sleep or hibernate.
    Suspend,
    /// The system resumed (automatic resume, sent whether or not a user is present).
    Resume,
}

/// The event of a power broadcast type (`PBT_*`), if the collector reacts to it.
pub fn event_for(kind: u32) -> Option<PowerEvent> {
    match kind {
        PBT_APMSUSPEND => Some(PowerEvent::Suspend),
        PBT_APMRESUMEAUTOMATIC => Some(PowerEvent::Resume),
        _ => None,
    }
}

type Callback = Box<dyn Fn(PowerEvent) + Send + Sync>;

/// The callback context. It and the subscribe parameters are leaked on purpose (a few bytes per
/// registration): the documentation does not say whether unregistration waits for a callback already running,
/// so freeing them could race. The closure itself is dropped at unregistration, under the lock a running
/// callback holds.
type Context = Mutex<Option<Callback>>;

unsafe extern "system" fn on_power(
    context: *const core::ffi::c_void,
    kind: u32,
    _setting: *const core::ffi::c_void,
) -> u32 {
    // A panic must not unwind into Windows (it would abort the process).
    let _ = std::panic::catch_unwind(|| {
        let Some(event) = event_for(kind) else {
            return;
        };
        // SAFETY: `context` is the leaked, never-freed `Context` given at registration, valid for the whole
        // process lifetime.
        let ctx = unsafe { &*context.cast::<Context>() };
        dispatch(ctx, event);
    });
    ERROR_SUCCESS
}

/// Calls the registered callback, if any, with `event`. A panic of the callback is caught inside the lock,
/// so the mutex is never poisoned and later events still reach the callback (SG1A-F12); a poisoned lock is
/// used anyway (the `Option` it guards is always valid).
fn dispatch(ctx: &Context, event: PowerEvent) {
    let callback = ctx.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = callback.as_ref() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(event)));
    }
}

/// A registration; dropping it unregisters and drops the callback. Never drop it from inside its own
/// callback: unregistration and the callback's lock would wait for each other (agent review I-5).
pub struct SuspendResumeNotification {
    /// The `HPOWERNOTIFY` registration handle.
    handle: isize,
    context: &'static Context,
}

impl SuspendResumeNotification {
    /// Calls `callback` on every suspend and resume until the returned value is dropped.
    pub fn register(
        callback: impl Fn(PowerEvent) + Send + Sync + 'static,
    ) -> Result<SuspendResumeNotification> {
        let callback: Callback = Box::new(callback);
        let context: &'static Context = Box::leak(Box::new(Mutex::new(Some(callback))));
        let params: &'static mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS =
            Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_power),
                Context: std::ptr::from_ref(context).cast_mut().cast(),
            }));
        let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: with DEVICE_NOTIFY_CALLBACK the recipient is a pointer to DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS;
        // it and the context it names are leaked, so they outlive every possible callback (Windows only reads
        // through the context pointer it hands back); the callback has the documented signature and never
        // unwinds; `handle` is a valid out pointer.
        let status = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                std::ptr::from_mut(params).cast(),
                &mut handle,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(Error::win32(
                "PowerRegisterSuspendResumeNotification",
                status,
            ));
        }
        Ok(SuspendResumeNotification {
            handle: handle as isize,
            context,
        })
    }
}

impl Drop for SuspendResumeNotification {
    fn drop(&mut self) {
        // SAFETY: `handle` came from the successful registration and is unregistered once, here.
        let _ = unsafe { PowerUnregisterSuspendResumeNotification(self.handle) };
        *self.context.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn only_suspend_and_automatic_resume_are_reported() {
        assert_eq!(event_for(PBT_APMSUSPEND), Some(PowerEvent::Suspend));
        assert_eq!(event_for(PBT_APMRESUMEAUTOMATIC), Some(PowerEvent::Resume));
        // PBT_APMRESUMESUSPEND (7), PBT_APMPOWERSTATUSCHANGE (10), PBT_POWERSETTINGCHANGE (0x8013).
        for other in [7, 10, 0x8013] {
            assert_eq!(event_for(other), None);
        }
    }

    /// Regression (SG1A-F12): a callback that panics once still gets the later events, and the lock is not
    /// poisoned.
    #[test]
    fn a_panicking_callback_does_not_stop_later_events() {
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = Arc::clone(&calls);
        let callback: Callback = Box::new(move |_| {
            if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                panic!("test callback panic");
            }
        });
        let ctx: Context = Mutex::new(Some(callback));
        dispatch(&ctx, PowerEvent::Suspend);
        dispatch(&ctx, PowerEvent::Resume);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(!ctx.is_poisoned());
    }

    #[test]
    fn os_registration_works_without_a_window_and_unregistering_drops_the_callback() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&seen);
        let n = SuspendResumeNotification::register(move |e| {
            if let Ok(mut v) = held.lock() {
                v.push(e);
            }
        })
        .expect("registered non-elevated in a console process");
        assert_eq!(Arc::strong_count(&seen), 2);
        drop(n);
        assert_eq!(Arc::strong_count(&seen), 1, "the callback is gone");
    }
}
