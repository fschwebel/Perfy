//! Read-only service control manager queries (threat model section 9.5, SG1-12): the list of driver and
//! Win32 services with their state, image path and start type, one service's configuration and state, and
//! the difference between two snapshots. The Ryzen Master helper sequence takes a snapshot before, between
//! and after its helper runs: `Device.dll` imports `CreateServiceW` and `StartServiceW`, and a SYSTEM
//! process could register, reconfigure or start a driver through the SCM. A new service, the pinned
//! driver's disappearance, a changed image path or start type of any service or driver, a type change with
//! a driver bit before or after, and a state change of any driver are side effects that disable the SDK
//! (SG1A-F03); here a driver is any service whose type is not Win32-only (a Win32 bit, and no driver or
//! undocumented bit, `is_win32_only`). State changes of Win32 services are recorded apart: they also
//! happen without the SDK (trigger-start services), and starting an existing Win32 service runs no new
//! code. So are a foreign service's disappearance (BC-2512) and the type change of a service that is
//! Win32-only before and after: Windows sets the bits of its per-user service instances itself
//! (`P9RdrService_<luid>` from 0xE0 to 0xF0), and such a change loads no kernel code (DEC-165, BC-2731).
//! The exemption covers the type the SCM reports only: a changed registry `Type` value stays a side effect
//! (`crate::svcreg`).
//!
//! Every handle is opened with query rights only (`SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE`,
//! `SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS`); nothing is ever started, stopped or changed.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, wide_z};
use crate::error::{Error, Result};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW, QueryServiceStatusEx,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
    SC_STATUS_PROCESS_INFO, SERVICE_ADAPTER, SERVICE_DRIVER, SERVICE_QUERY_CONFIG,
    SERVICE_QUERY_STATUS, SERVICE_STATE_ALL, SERVICE_STATUS_PROCESS, SERVICE_WIN32,
};

/// `SERVICE_RUNNING`.
pub const RUNNING: u32 = 4;
/// `ERROR_SERVICE_DOES_NOT_EXIST`.
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
/// `ERROR_MORE_DATA` / `ERROR_INSUFFICIENT_BUFFER`.
const ERROR_MORE_DATA: u32 = 234;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
/// Largest SCM buffer accepted.
const MAX_BUFFER: usize = 8 << 20;

/// The service-type bits a Win32-only type may hold (winsvc.h): `SERVICE_WIN32_OWN_PROCESS` 0x10,
/// `SERVICE_WIN32_SHARE_PROCESS` 0x20, `SERVICE_USER_SERVICE` 0x40, `SERVICE_USERSERVICE_INSTANCE` 0x80,
/// `SERVICE_INTERACTIVE_PROCESS` 0x100 and `SERVICE_PKG_SERVICE` 0x200.
const WIN32_ONLY_BITS: u32 = 0x3F0;
// None of the driver bits (`SERVICE_KERNEL_DRIVER`, `SERVICE_FILE_SYSTEM_DRIVER` and
// `SERVICE_RECOGNIZER_DRIVER` in `SERVICE_DRIVER`, and `SERVICE_ADAPTER`) is among them.
const _: () = assert!(WIN32_ONLY_BITS & (SERVICE_DRIVER | SERVICE_ADAPTER) == 0);

/// Whether a service type is a Win32 service with no driver bit: `SERVICE_WIN32_OWN_PROCESS` or
/// `SERVICE_WIN32_SHARE_PROCESS` set, and no bit outside `WIN32_ONLY_BITS`, so none of the driver bits
/// (`SERVICE_KERNEL_DRIVER`, `SERVICE_FILE_SYSTEM_DRIVER`, `SERVICE_ADAPTER`, `SERVICE_RECOGNIZER_DRIVER`)
/// and no undocumented bit (fail closed, SVC-F03). A change between two such types loads no kernel code
/// (DEC-165).
pub fn is_win32_only(kind: u32) -> bool {
    kind & !WIN32_ONLY_BITS == 0 && kind & SERVICE_WIN32 != 0
}

/// One service of a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ServiceEntry {
    pub name: String,
    /// `dwServiceType`.
    pub kind: u32,
    /// `dwCurrentState`.
    pub state: u32,
    /// `lpBinaryPathName` and `dwStartType`, or the Win32 error code when the configuration could not be
    /// read (a service deleted meanwhile, or one whose descriptor refuses `SERVICE_QUERY_CONFIG`).
    pub config: std::result::Result<(String, u32), u32>,
}

/// The differences between two snapshots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Side effects: new services, a vanished pinned driver, changed image paths or start types of any
    /// service or driver, type changes with a driver bit before or after, driver state changes,
    /// configurations that became readable or unreadable. A driver is any type that is not Win32-only
    /// (`is_win32_only`).
    pub side_effects: Vec<String>,
    /// Changes not attributed to the vendor component (recorded, not side effects): vanished services other
    /// than the pinned driver, since loading a driver does not delete a foreign service and other vendors'
    /// transient services come and go on their own (BC-2512); and type changes of a service that is a Win32
    /// service with no driver bit before and after, which Windows makes itself for its per-user service
    /// instances and which load no kernel code (DEC-165, BC-2731).
    pub foreign_changes: Vec<String>,
    /// State changes of Win32 services with no driver bit before and after (recorded, not side effects).
    pub service_state_changes: Vec<String>,
}

/// The configuration and state of one service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceConfig {
    pub image_path: String,
    pub start_type: u32,
    pub kind: u32,
    pub state: u32,
}

struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful OpenSCManagerW or OpenServiceW and is closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager() -> Result<ScHandle> {
    // SAFETY: null machine and database names mean the local active database; query rights only.
    let h = unsafe {
        OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        )
    };
    if h.is_null() {
        return Err(Error::last("OpenSCManagerW"));
    }
    Ok(ScHandle(h))
}

/// A NUL-terminated UTF-16 string at `p` (null gives an empty string), at most 32 767 units.
///
/// # Safety
///
/// `p` is null or points to a NUL-terminated UTF-16 string inside a live buffer.
pub(crate) unsafe fn wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: the caller guarantees a NUL-terminated string; the loop stops at the NUL or the cap.
    while len < 32_767 && {
        let at = p.wrapping_add(len);
        // SAFETY: `at` is inside the NUL-terminated string (the loop stops at its NUL).
        unsafe { *at }
    } != 0
    {
        len = len.saturating_add(1);
    }
    // SAFETY: `len` units starting at `p` were just read.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
}

/// Every driver and Win32 service of the local SCM with its state, image path and start type, sorted by
/// name.
pub fn list_services() -> Result<Vec<ServiceEntry>> {
    let scm = manager()?;
    let mut out = Vec::new();
    let mut resume = 0u32;
    let mut size = 64usize << 10;
    for _ in 0..64 {
        let mut buf = AlignedBuf::zeroed(size);
        let mut needed = 0u32;
        let mut returned = 0u32;
        // SAFETY: the SCM handle is open with SC_MANAGER_ENUMERATE_SERVICE; the buffer is writable for
        // its capacity and 8-byte aligned; every out pointer is valid; no group filter.
        let ok = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_DRIVER | SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr().cast(),
                buf.capacity_u32(),
                &mut needed,
                &mut returned,
                &mut resume,
                std::ptr::null(),
            )
        };
        let more = if ok == 0 {
            let e = Error::last("EnumServicesStatusExW");
            if e.code().map(|(_, c)| c) != Some(ERROR_MORE_DATA) {
                return Err(e);
            }
            true
        } else {
            false
        };
        let entries = buf.as_mut_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        for i in 0..usize::try_from(returned).unwrap_or(0) {
            // SAFETY: the SCM wrote `returned` entries at the start of the buffer; their string pointers
            // point inside the same live buffer.
            let at = entries.wrapping_add(i);
            // SAFETY: as above; `at` is the i-th entry the SCM wrote, inside the buffer.
            let e = unsafe { &*at };
            out.push(ServiceEntry {
                // SAFETY: as above, a NUL-terminated name inside the buffer.
                name: unsafe { wide_ptr(e.lpServiceName) },
                kind: e.ServiceStatusProcess.dwServiceType,
                state: e.ServiceStatusProcess.dwCurrentState,
                config: Err(0),
            });
        }
        if !more {
            for entry in &mut out {
                entry.config = match open_service(&scm, &entry.name) {
                    Ok(Some(service)) => {
                        query_config(&service).map_err(|e| e.code().map_or(0, |(_, c)| c))
                    }
                    Ok(None) => Err(ERROR_SERVICE_DOES_NOT_EXIST),
                    Err(e) => Err(e.code().map_or(0, |(_, c)| c)),
                };
            }
            out.sort();
            return Ok(out);
        }
        if returned == 0 {
            size = usize::try_from(needed)
                .unwrap_or(MAX_BUFFER)
                .max(size.saturating_mul(2));
            if size > MAX_BUFFER {
                return Err(Error::TooLarge {
                    api: "EnumServicesStatusExW",
                    needed: size,
                });
            }
        }
    }
    Err(Error::Malformed {
        api: "EnumServicesStatusExW",
        what: "the enumeration did not end",
    })
}

/// Opens `name` with query rights only; `None` when no such service exists.
fn open_service(scm: &ScHandle, name: &str) -> Result<Option<ScHandle>> {
    let wide = wide_z(name);
    // SAFETY: the SCM handle is open; `wide` is NUL-terminated; query rights only.
    let h = unsafe {
        OpenServiceW(
            scm.0,
            wide.as_ptr(),
            SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS,
        )
    };
    if h.is_null() {
        let e = Error::last("OpenServiceW");
        if e.code().map(|(_, c)| c) == Some(ERROR_SERVICE_DOES_NOT_EXIST) {
            return Ok(None);
        }
        return Err(e);
    }
    Ok(Some(ScHandle(h)))
}

/// The image path and start type of an open service.
fn query_config(service: &ScHandle) -> Result<(String, u32)> {
    let mut size = 1024usize;
    loop {
        let mut buf = AlignedBuf::zeroed(size);
        let mut needed = 0u32;
        // SAFETY: the service handle has SERVICE_QUERY_CONFIG; the buffer is writable for its capacity
        // and 8-byte aligned (QUERY_SERVICE_CONFIGW needs pointer alignment).
        let ok = unsafe {
            QueryServiceConfigW(
                service.0,
                buf.as_mut_ptr().cast(),
                buf.capacity_u32(),
                &mut needed,
            )
        };
        if ok != 0 {
            // SAFETY: the SCM wrote a QUERY_SERVICE_CONFIGW at the start of the buffer, with string
            // pointers into the same live buffer.
            let c = unsafe { &*buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
            // SAFETY: as above.
            let image_path = unsafe { wide_ptr(c.lpBinaryPathName) };
            return Ok((image_path, c.dwStartType));
        }
        let e = Error::last("QueryServiceConfigW");
        let code = e.code().map(|(_, c)| c);
        let grow = usize::try_from(needed).unwrap_or(MAX_BUFFER);
        if code != Some(ERROR_INSUFFICIENT_BUFFER) || grow > MAX_BUFFER || grow <= size {
            return Err(e);
        }
        size = grow;
    }
}

/// The configuration and state of `name`, or `None` when no such service exists.
pub fn query_service(name: &str) -> Result<Option<ServiceConfig>> {
    let scm = manager()?;
    let Some(service) = open_service(&scm, name)? else {
        return Ok(None);
    };
    let config = query_config(&service)?;
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    let len = u32::try_from(std::mem::size_of::<SERVICE_STATUS_PROCESS>()).unwrap_or(0);
    // SAFETY: the service handle has SERVICE_QUERY_STATUS; `status` is writable for `len` bytes.
    let ok = unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            std::ptr::from_mut(&mut status).cast(),
            len,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(Error::last("QueryServiceStatusEx"));
    }
    Ok(Some(ServiceConfig {
        image_path: config.0,
        start_type: config.1,
        kind: status.dwServiceType,
        state: status.dwCurrentState,
    }))
}

/// The process id of the running service `name` (`QueryServiceStatusEx`, opened with SERVICE_QUERY_STATUS
/// only): `None` when no such service exists or it has no process (stopped). Pipe clients compare it with the
/// pipe server's PID (ipc.md §4, M3b.8).
pub fn service_process_id(name: &str) -> Result<Option<u32>> {
    let scm = manager()?;
    let wide = wide_z(name);
    // SAFETY: the SCM handle is open; `wide` is NUL-terminated; status right only.
    let h = unsafe { OpenServiceW(scm.0, wide.as_ptr(), SERVICE_QUERY_STATUS) };
    if h.is_null() {
        let e = Error::last("OpenServiceW");
        if e.code().map(|(_, c)| c) == Some(ERROR_SERVICE_DOES_NOT_EXIST) {
            return Ok(None);
        }
        return Err(e);
    }
    let service = ScHandle(h);
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    let len = u32::try_from(std::mem::size_of::<SERVICE_STATUS_PROCESS>()).unwrap_or(0);
    // SAFETY: the service handle has SERVICE_QUERY_STATUS; `status` is writable for `len` bytes.
    let ok = unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            std::ptr::from_mut(&mut status).cast(),
            len,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(Error::last("QueryServiceStatusEx"));
    }
    Ok((status.dwProcessId != 0).then_some(status.dwProcessId))
}

/// The differences between two snapshots (see [`SnapshotDiff`]). `pinned_driver` is the driver service
/// the vendor component is expected to use: its disappearance is a side effect, a foreign service's
/// disappearance is a foreign change (BC-2512, names compared case-insensitively). A type change is a
/// foreign change when both types are Win32-only (`is_win32_only`, DEC-165) and a side effect otherwise.
pub fn diff(before: &[ServiceEntry], after: &[ServiceEntry], pinned_driver: &str) -> SnapshotDiff {
    let mut out = SnapshotDiff::default();
    for a in after {
        let Some(b) = before.iter().find(|b| b.name.eq_ignore_ascii_case(&a.name)) else {
            out.side_effects.push(format!("new service {}", a.name));
            continue;
        };
        if b.kind != a.kind {
            if is_win32_only(b.kind) && is_win32_only(a.kind) {
                out.foreign_changes.push(format!(
                    "service {} changed type (0x{:X} to 0x{:X}, no driver bit)",
                    a.name, b.kind, a.kind
                ));
            } else {
                out.side_effects
                    .push(format!("service {} changed type", a.name));
            }
        }
        match (&b.config, &a.config) {
            (Ok((bp, bs)), Ok((ap, as_))) => {
                if !bp.eq_ignore_ascii_case(ap) {
                    out.side_effects
                        .push(format!("service {} changed its image path", a.name));
                }
                if bs != as_ {
                    out.side_effects.push(format!(
                        "service {} changed its start type ({bs} to {as_})",
                        a.name
                    ));
                }
            }
            (Err(_), Err(_)) => {}
            _ => out.side_effects.push(format!(
                "the configuration of service {} became readable or unreadable",
                a.name
            )),
        }
        if b.state != a.state {
            let text = format!(
                "service {} changed state ({} to {})",
                a.name, b.state, a.state
            );
            if is_win32_only(b.kind) && is_win32_only(a.kind) {
                out.service_state_changes.push(text);
            } else {
                out.side_effects.push(text);
            }
        }
    }
    for b in before {
        if !after.iter().any(|a| a.name.eq_ignore_ascii_case(&b.name)) {
            let gone = format!("service {} disappeared", b.name);
            if b.name.eq_ignore_ascii_case(pinned_driver) {
                out.side_effects.push(gone);
            } else {
                out.foreign_changes.push(gone);
            }
        }
    }
    out
}

/// The differences between two configurations of the same driver service: image path and start type.
pub fn config_diff(before: &ServiceConfig, after: &ServiceConfig) -> Vec<String> {
    let mut out = Vec::new();
    if !before.image_path.eq_ignore_ascii_case(&after.image_path) {
        out.push("the driver image path changed".to_owned());
    }
    if before.start_type != after.start_type {
        out.push("the driver start type changed".to_owned());
    }
    out
}

/// The DOS path of a driver `ImagePath` as the SCM stores it (`\SystemRoot\...`, `System32\...`,
/// `\??\X:\...` or `X:\...`), or `None` for any other form.
pub fn driver_path(image_path: &str, system_root: &str) -> Option<String> {
    let root = system_root.trim_end_matches('\\');
    let p = image_path.trim().trim_matches('"');
    let lower = p.to_ascii_lowercase();
    let out = if let Some(rest) = lower.strip_prefix("\\systemroot\\") {
        format!("{root}\\{}", p.get(p.len().checked_sub(rest.len())?..)?)
    } else if lower.starts_with("system32\\") {
        format!("{root}\\{p}")
    } else if let Some(rest) = p.strip_prefix("\\??\\") {
        rest.to_owned()
    } else {
        p.to_owned()
    };
    let b = out.as_bytes();
    let plain = b.len() > 3
        && b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.get(1) == Some(&b':')
        && b.get(2) == Some(&b'\\')
        && !out.contains("\\..\\")
        && !out.contains("\\.\\");
    plain.then_some(out)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    const STOPPED: u32 = 1;

    fn entry(name: &str, kind: u32) -> ServiceEntry {
        ServiceEntry {
            name: name.to_owned(),
            kind,
            state: RUNNING,
            config: Ok((format!("\\SystemRoot\\{name}.sys"), 3)),
        }
    }

    #[test]
    fn the_local_scm_lists_drivers_and_services() {
        let list = list_services().unwrap();
        assert!(list.len() > 100, "{}", list.len());
        let event_log = list
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case("EventLog"))
            .unwrap();
        let (image, _) = event_log.config.as_ref().unwrap();
        assert!(image.to_ascii_lowercase().contains("svchost"), "{image}");
        assert!(
            list.iter()
                .any(|s| s.kind & SERVICE_DRIVER != 0 && s.config.is_ok())
        );
        assert!(list.windows(2).all(|w| w[0] <= w[1]), "sorted");
    }

    /// SG1A-F03: a driver that starts, and any service whose image path or start type changes, is a
    /// side effect; a Win32 service that changes state is recorded apart.
    #[test]
    fn driver_starts_and_configuration_changes_are_side_effects() {
        let mut stopped_driver = entry("OtherDrv", 1);
        stopped_driver.state = STOPPED;
        let before = vec![entry("A", 16), stopped_driver, entry("B", 2)];
        let mut after = before.clone();
        after[1].state = RUNNING;
        let d = diff(&before, &after, "PinnedDrv");
        assert_eq!(d.side_effects, ["service OtherDrv changed state (1 to 4)"]);
        assert!(d.service_state_changes.is_empty());
        let mut after = before.clone();
        after[0].state = STOPPED;
        let d = diff(&before, &after, "PinnedDrv");
        assert!(d.side_effects.is_empty());
        assert_eq!(
            d.service_state_changes,
            ["service A changed state (4 to 1)"]
        );
        let mut after = before.clone();
        after[2].config = Ok(("\\??\\C:\\Users\\x\\evil.sys".to_owned(), 3));
        after[0].config = Ok(("\\SystemRoot\\A.sys".to_owned(), 2));
        assert_eq!(
            diff(&before, &after, "PinnedDrv").side_effects,
            [
                "service A changed its start type (3 to 2)",
                "service B changed its image path"
            ]
        );
        let mut after = before.clone();
        after[2].config = Err(5);
        assert_eq!(diff(&before, &after, "PinnedDrv").side_effects.len(), 1);
        let mut unreadable = before.clone();
        unreadable[2].config = Err(5);
        assert!(
            diff(&unreadable, &unreadable, "PinnedDrv")
                .side_effects
                .is_empty()
        );
    }

    #[test]
    fn a_service_configuration_is_read_and_a_missing_one_is_none() {
        let c = query_service("EventLog").unwrap().unwrap();
        assert!(
            c.image_path.to_ascii_lowercase().contains("svchost"),
            "{c:?}"
        );
        assert_eq!(c.state, RUNNING);
        assert_eq!(query_service("PerfyNoSuchService-0f3a").unwrap(), None);
    }

    /// The running EventLog service has a process; a missing service has none.
    #[test]
    fn a_running_service_has_a_process_id() {
        assert!(
            service_process_id("EventLog")
                .unwrap()
                .is_some_and(|p| p > 4)
        );
        assert_eq!(service_process_id("PerfyNoSuchService-0f3a").unwrap(), None);
    }

    #[test]
    fn diffs_report_new_vanished_and_changed_services() {
        let before = vec![entry("A", 1), entry("B", 16)];
        let mut after = before.clone();
        after[1].state = 1;
        assert!(
            diff(&before, &after, "B").side_effects.is_empty(),
            "Win32 state changes are not side effects"
        );
        after.push(entry("NewDrv", 1));
        after[0].kind = 2;
        let found = diff(&before, &after, "B");
        assert_eq!(
            found.side_effects,
            ["service A changed type", "new service NewDrv"]
        );
        // BC-2512: the pinned driver's disappearance is a side effect (any case), a foreign service's is a
        // foreign change.
        assert_eq!(
            diff(&before, &before[..1], "b").side_effects,
            ["service B disappeared"]
        );
        let foreign = diff(&before, &before[..1], "A");
        assert!(foreign.side_effects.is_empty(), "{foreign:?}");
        assert_eq!(foreign.foreign_changes, ["service B disappeared"]);
        let c = ServiceConfig {
            image_path: "x".to_owned(),
            start_type: 2,
            kind: 1,
            state: RUNNING,
        };
        let mut d = c.clone();
        assert!(config_diff(&c, &d).is_empty());
        d.start_type = 3;
        d.image_path = "y".to_owned();
        assert_eq!(config_diff(&c, &d).len(), 2);
    }

    /// The type of `name` changed from `from` to `to`, nothing else.
    fn type_change(name: &str, from: u32, to: u32) -> SnapshotDiff {
        let before = vec![entry(name, from), entry("Other", 0x10)];
        let mut after = before.clone();
        after[0].kind = to;
        diff(&before, &after, "PinnedDrv")
    }

    /// DEC-165, BC-2731: a type change between two Win32-only types is recorded, not a side effect. Seen live
    /// on 0.1.760: Windows' per-user Plan 9 redirector instance `P9RdrService_<luid>` reported 0xF0 where it
    /// had reported 0xE0, and the broker disabled PawnIO.
    #[test]
    fn a_win32_only_type_change_is_recorded_not_a_side_effect() {
        for (from, to) in [
            (0xE0, 0xF0),
            (0xF0, 0xE0),
            (0x10, 0x20),
            (0x60, 0x50),
            (0x10, 0x110),
            (0x210, 0x10),
            (0x120, 0x320),
        ] {
            let d = type_change("P9RdrService_b2af4", from, to);
            assert_eq!(
                (d.side_effects, d.foreign_changes),
                (
                    Vec::<String>::new(),
                    vec![format!(
                        "service P9RdrService_b2af4 changed type (0x{from:X} to 0x{to:X}, no driver bit)"
                    )]
                ),
                "0x{from:X} to 0x{to:X}"
            );
        }
    }

    /// SVC-F03: a type change to or from a type with an undocumented bit (above 0x200), or with only the
    /// interactive or packaged bit and no Win32 bit, stays a side effect (fail closed).
    #[test]
    fn a_type_change_with_an_undocumented_bit_or_no_win32_bit_is_a_side_effect() {
        for (from, to) in [
            (0x10, 0x8000_0010),
            (0x8000_0010, 0x10),
            (0x0001_0020, 0x20),
            (0xF0, 0xFFFF_FFF0),
            (0x10, 0x400),
            (0x10, 0x100),
            (0x200, 0x210),
        ] {
            let d = type_change("Svc", from, to);
            assert_eq!(
                (d.side_effects, d.foreign_changes),
                (vec!["service Svc changed type".to_owned()], Vec::new()),
                "0x{from:X} to 0x{to:X}"
            );
        }
    }

    /// DEC-165: a type change with a driver bit (kernel, file system, adapter or recognizer) before or after,
    /// or with no Win32 bit on one side, stays a side effect.
    #[test]
    fn a_type_change_with_a_driver_bit_is_a_side_effect() {
        for (from, to) in [
            (0x10, 0x01),
            (0xE0, 0xE1),
            (0x01, 0x10),
            (0x01, 0x02),
            (0x02, 0x08),
            (0x20, 0x24),
            (0xF0, 0xF8),
            (0x10, 0x00),
            (0x00, 0x10),
        ] {
            let d = type_change("Svc", from, to);
            assert_eq!(
                (d.side_effects, d.foreign_changes),
                (vec!["service Svc changed type".to_owned()], Vec::new()),
                "0x{from:X} to 0x{to:X}"
            );
        }
    }

    /// BC-2731: the state change of a service with the adapter bit, which `SERVICE_DRIVER` (0xB) leaves out,
    /// with no Win32 bit or with an undocumented bit, is a side effect like a driver's; a Win32-only service's is
    /// recorded.
    #[test]
    fn a_state_change_of_a_type_that_is_not_win32_only_is_a_side_effect() {
        for kind in [0x14, 0x04, 0x01, 0x00, 0x8000_0010] {
            let before = vec![entry("Svc", kind)];
            let mut after = before.clone();
            after[0].state = STOPPED;
            assert_eq!(
                diff(&before, &after, "PinnedDrv").side_effects,
                ["service Svc changed state (4 to 1)"],
                "0x{kind:X}"
            );
        }
        let before = vec![entry("Svc", 0xE0)];
        let mut after = before.clone();
        after[0].state = STOPPED;
        let d = diff(&before, &after, "PinnedDrv");
        assert_eq!(
            (d.side_effects, d.service_state_changes),
            (
                Vec::new(),
                vec!["service Svc changed state (4 to 1)".to_owned()]
            )
        );
    }

    /// DEC-165: a user service's image path and start type stay guarded, also next to a recorded type change.
    #[test]
    fn a_user_service_image_path_or_start_type_change_is_a_side_effect() {
        let before = vec![entry("P9RdrService_b2af4", 0xE0)];
        let mut after = before.clone();
        after[0].kind = 0xF0;
        after[0].config = Ok(("C:\\Users\\x\\evil.exe".to_owned(), 2));
        let d = diff(&before, &after, "PinnedDrv");
        assert_eq!(
            d.side_effects,
            [
                "service P9RdrService_b2af4 changed its image path",
                "service P9RdrService_b2af4 changed its start type (3 to 2)"
            ]
        );
    }

    #[test]
    fn driver_image_paths_resolve_to_dos_paths() {
        let root = "C:\\Windows";
        assert_eq!(
            driver_path("\\SystemRoot\\System32\\drivers\\x.sys", root).as_deref(),
            Some("C:\\Windows\\System32\\drivers\\x.sys")
        );
        assert_eq!(
            driver_path("System32\\drivers\\x.sys", root).as_deref(),
            Some("C:\\Windows\\System32\\drivers\\x.sys")
        );
        assert_eq!(
            driver_path("\\??\\C:\\Program Files\\V\\x.sys", root).as_deref(),
            Some("C:\\Program Files\\V\\x.sys")
        );
        assert_eq!(driver_path("x.sys", root), None);
        assert_eq!(driver_path("C:\\a\\..\\x.sys", root), None);
        assert_eq!(driver_path("\\Device\\x", root), None);
    }
}
