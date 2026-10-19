//! Named mutexes that serialise hardware-bus access across monitoring tools (security-architecture.md §6,
//! sensors.md §10, M9): `Global\Access_ISABUS.HTP.Method` (Super I/O ports), `Global\Access_SMBUS.HTP.Method`
//! (SMBus) and `Global\Access_PCI` (PCI configuration and SMN), the names HWiNFO, LibreHardwareMonitor and other
//! tools wait on before they touch a bus.
//!
//! - [`BusMutex::create`] (the broker, at start): creates a missing mutex with the given descriptor, or opens the
//!   existing one; the broker keeps the handle, so the name cannot be taken over while it runs.
//! - [`BusMutex::open`] (the PawnIO helper): opens an existing mutex for `SYNCHRONIZE | MUTEX_MODIFY_STATE` only.
//! - [`BusMutex::wait`]: a bounded wait. A timeout is `Contended` for the caller (the cycle is skipped);
//!   `WAIT_ABANDONED` means the mutex was acquired from an owner that ended while holding it, so the caller
//!   re-initialises the device before using it. The returned [`Held`] releases the mutex when dropped, on the
//!   thread that acquired it (it is neither `Send` nor `Sync`).
//!
//! Names are `Global\<name>` or `Local\<name>`, printable ASCII without a further backslash. Tests use
//! `Local\perfy-test-<uuid>-...` or `Global\perfy-test-<uuid>-...` names, never the production ones.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use crate::sddl::SecurityDescriptor;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexExW, MUTEX_MODIFY_STATE, OpenMutexW, ReleaseMutex, WaitForSingleObject,
};

/// `SYNCHRONIZE`: wait on the object.
const SYNCHRONIZE: u32 = 0x0010_0000;
/// The rights a bus user needs: wait and release, nothing else.
pub const ACCESS: u32 = SYNCHRONIZE | MUTEX_MODIFY_STATE;
/// Longest name accepted, in bytes.
pub const MAX_NAME: usize = 128;
/// Longest wait accepted.
pub const MAX_WAIT: Duration = Duration::from_secs(5);

/// A named bus mutex.
#[derive(Debug)]
pub struct BusMutex {
    handle: OwnedHandle,
    name: String,
}

/// The result of a bounded wait.
#[derive(Debug)]
pub enum Wait<'a> {
    /// Acquired.
    Acquired(Held<'a>),
    /// Acquired from an owner that ended while it held the mutex: the device's state is unknown.
    Abandoned(Held<'a>),
    /// Another holder kept it for the whole wait.
    TimedOut,
}

/// An acquired bus mutex; dropping it releases the mutex (on the acquiring thread: not `Send`).
#[derive(Debug)]
pub struct Held<'a> {
    mutex: &'a BusMutex,
    _thread_bound: PhantomData<*const ()>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle is a live mutex handle with MUTEX_MODIFY_STATE, owned by this thread since the wait
        // that produced this value (Held is neither Send nor Sync, so it is dropped on that thread).
        let _ = unsafe { ReleaseMutex(self.mutex.handle.as_raw_handle()) };
    }
}

/// Whether `name` is a `Global\` or `Local\` name of printable ASCII without another backslash.
pub fn valid_name(name: &str) -> bool {
    let rest = name
        .strip_prefix("Global\\")
        .or_else(|| name.strip_prefix("Local\\"));
    name.len() <= MAX_NAME
        && rest.is_some_and(|r| {
            !r.is_empty() && r.bytes().all(|b| (0x21..=0x7e).contains(&b) && b != b'\\')
        })
}

fn checked(name: &str) -> Result<Vec<u16>> {
    if valid_name(name) {
        Ok(wide_z(name))
    } else {
        Err(Error::Malformed {
            api: "CreateMutexExW",
            what: "mutex name outside Global\\ or Local\\ printable ASCII",
        })
    }
}

impl BusMutex {
    /// Opens the existing mutex `name` for [`ACCESS`]; `Ok(None)` when no object of that name exists.
    pub fn open(name: &str) -> Result<Option<BusMutex>> {
        let wide = checked(name)?;
        // SAFETY: `wide` is a NUL-terminated UTF-16 name that outlives the call; the handle is not inheritable.
        let h = unsafe { OpenMutexW(ACCESS, 0, wide.as_ptr()) };
        if h.is_null() {
            // SAFETY: no arguments; reads this thread's last-error value right after the failed call.
            let code = unsafe { GetLastError() };
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            return Err(Error::win32("OpenMutexW", code));
        }
        Ok(Some(BusMutex {
            // SAFETY: `h` is a fresh, valid handle that nothing else owns.
            handle: unsafe { OwnedHandle::from_raw_handle(h) },
            name: name.to_owned(),
        }))
    }

    /// Creates the mutex `name` with the descriptor `sddl` (not owned), or opens the existing one (whose
    /// descriptor stays as its creator set it); returns it and whether this call created it.
    pub fn create(name: &str, sddl: &str) -> Result<(BusMutex, bool)> {
        let wide = checked(name)?;
        let mut sd = SecurityDescriptor::from_sddl(sddl)?;
        let attributes = sd.attributes();
        // SAFETY: `attributes` points at `sd`, which outlives the call; `wide` is a NUL-terminated name; flags 0
        // (not initially owned); the access mask is the bus user's.
        let h = unsafe { CreateMutexExW(&attributes, wide.as_ptr(), 0, ACCESS) };
        // SAFETY: no arguments; reads the last-error value CreateMutexExW set (ERROR_ALREADY_EXISTS on success
        // for an existing object).
        let code = unsafe { GetLastError() };
        if h.is_null() {
            return Err(Error::win32("CreateMutexExW", code));
        }
        let mutex = BusMutex {
            // SAFETY: `h` is a fresh, valid handle that nothing else owns.
            handle: unsafe { OwnedHandle::from_raw_handle(h) },
            name: name.to_owned(),
        };
        Ok((mutex, code != ERROR_ALREADY_EXISTS))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Waits at most `timeout` (capped at [`MAX_WAIT`]) for the mutex.
    pub fn wait(&self, timeout: Duration) -> Result<Wait<'_>> {
        let ms = u32::try_from(timeout.min(MAX_WAIT).as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle is a live mutex handle with SYNCHRONIZE; the wait is bounded.
        let r = unsafe { WaitForSingleObject(self.handle.as_raw_handle(), ms) };
        let held = || Held {
            mutex: self,
            _thread_bound: PhantomData,
        };
        match r {
            WAIT_OBJECT_0 => Ok(Wait::Acquired(held())),
            WAIT_ABANDONED => Ok(Wait::Abandoned(held())),
            WAIT_TIMEOUT => Ok(Wait::TimedOut),
            _ => Err(Error::last("WaitForSingleObject")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A unique test name in the session namespace.
    fn test_name(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("Local\\perfy-test-{}-{nanos:x}-{tag}", std::process::id())
    }

    fn own_sddl() -> String {
        let me = crate::token::process_user_sid().unwrap();
        format!("D:(A;;0x1F0001;;;{me})")
    }

    #[test]
    fn names_are_global_or_local_printable_ascii() {
        assert!(valid_name(r"Global\Access_ISABUS.HTP.Method"));
        assert!(valid_name(r"Global\Access_PCI"));
        assert!(valid_name(r"Local\perfy-test-1-2-x"));
        for bad in [
            r"Access_PCI",
            r"Global\",
            r"Global\a\b",
            r"Session\1\x",
            "Global\\a b",
            "Global\\\u{e9}",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(!valid_name(&format!("Global\\{}", "a".repeat(MAX_NAME))));
        assert!(BusMutex::open("Access_PCI").is_err());
    }

    /// A missing name opens as `None`; `create` makes it once and opens it the second time; `open` then finds it.
    #[test]
    fn os_create_opens_an_existing_mutex_and_open_finds_it() {
        let name = test_name("create");
        assert!(BusMutex::open(&name).unwrap().is_none());
        let (first, created) = BusMutex::create(&name, &own_sddl()).unwrap();
        assert!(created);
        let (_second, created) = BusMutex::create(&name, &own_sddl()).unwrap();
        assert!(!created, "the existing object is opened");
        assert!(BusMutex::open(&name).unwrap().is_some());
        assert_eq!(first.name(), name);
    }

    /// A holder on another thread makes a bounded wait time out (Contended); after the release it is acquired.
    #[test]
    fn os_a_held_mutex_times_out_then_is_acquired() {
        let name = test_name("held");
        let (mine, _) = BusMutex::create(&name, &own_sddl()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let other = name.clone();
        let t = std::thread::spawn(move || {
            let m = BusMutex::open(&other).unwrap().unwrap();
            let held = m.wait(Duration::from_secs(1)).unwrap();
            assert!(matches!(held, Wait::Acquired(_)));
            tx.send(()).unwrap();
            done_rx.recv().unwrap();
            drop(held);
        });
        rx.recv().unwrap();
        assert!(matches!(
            mine.wait(Duration::from_millis(50)).unwrap(),
            Wait::TimedOut
        ));
        done_tx.send(()).unwrap();
        t.join().unwrap();
        assert!(matches!(
            mine.wait(Duration::from_secs(1)).unwrap(),
            Wait::Acquired(_)
        ));
    }

    /// An owner thread that ends while holding the mutex leaves it abandoned: the next wait acquires it and says
    /// so, so the caller re-initialises the device.
    #[test]
    fn os_an_abandoned_mutex_is_acquired_and_reported() {
        let name = test_name("abandoned");
        let (mine, _) = BusMutex::create(&name, &own_sddl()).unwrap();
        let other = name.clone();
        std::thread::spawn(move || {
            let m = BusMutex::open(&other).unwrap().unwrap();
            let held = m.wait(Duration::from_secs(1)).unwrap();
            assert!(matches!(held, Wait::Acquired(_)));
            // The thread ends without releasing it.
            std::mem::forget(held);
            std::mem::forget(m);
        })
        .join()
        .unwrap();
        assert!(matches!(
            mine.wait(Duration::from_secs(1)).unwrap(),
            Wait::Abandoned(_)
        ));
        assert!(matches!(
            mine.wait(Duration::from_secs(1)).unwrap(),
            Wait::Acquired(_)
        ));
    }

    /// The descriptor given at creation is the object's: another account's descriptor (SYSTEM and Administrators
    /// only, the broker's) refuses this non-elevated user's open.
    #[test]
    fn os_the_broker_descriptor_refuses_a_standard_user() {
        let name = test_name("dacl");
        let created = BusMutex::create(&name, "D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)");
        // Created by this user with a DACL that grants this (non-elevated) token nothing: the creating handle
        // holds only what was asked at creation, and a second open is refused.
        let (_keep, _) = created.unwrap();
        assert!(BusMutex::open(&name).is_err());
    }
}
