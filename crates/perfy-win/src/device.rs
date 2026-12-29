//! Device handles and synchronous `DeviceIoControl`, plus device-interface enumeration through the
//! configuration manager.
//!
//! Hardware safety (docs/design/security-architecture.md section 7): handles are opened for query or
//! read access only ([`Access`]) and [`ioctl`] sends only the read-only control codes of [`ControlCode`],
//! the one allow-list of device control codes in Perfy (SG1-F16, BC-27). A new code is added there, with
//! a review of what it does, never passed as a number.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, split_multi_sz};
use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelSynchronousIo, DeviceIoControl};
use windows_sys::Win32::System::Ioctl::{
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_PREDICT_FAILURE, IOCTL_STORAGE_QUERY_PROPERTY,
};
use windows_sys::Win32::System::Power::{
    IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_TAG, IOCTL_EMI_GET_MEASUREMENT,
    IOCTL_EMI_GET_METADATA, IOCTL_EMI_GET_METADATA_SIZE, IOCTL_EMI_GET_VERSION,
};
use windows_sys::core::GUID;

/// `GENERIC_READ` (winnt.h).
const GENERIC_READ: u32 = 0x8000_0000;

/// The access a device handle is opened with: never write access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Zero access ("query-only" handle): enough for the storage queries.
    Query,
    /// `GENERIC_READ` (the Energy Meter and battery interfaces).
    Read,
}

impl Access {
    fn desired(self) -> u32 {
        match self {
            Access::Query => 0,
            Access::Read => GENERIC_READ,
        }
    }
}

/// The read-only device control codes Perfy sends: the only codes [`ioctl`] accepts. Each one reads
/// state; none changes a device setting, a file system or firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlCode {
    /// `IOCTL_STORAGE_QUERY_PROPERTY` (descriptors, NVMe and ATA log pages; the query type is
    /// `PropertyStandardQuery`).
    StorageQueryProperty,
    /// `IOCTL_STORAGE_GET_DEVICE_NUMBER`.
    StorageGetDeviceNumber,
    /// `IOCTL_STORAGE_PREDICT_FAILURE`.
    StoragePredictFailure,
    /// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` (0x560000, `FILE_ANY_ACCESS`): the disk numbers and byte ranges a
    /// volume occupies; reads the volume manager's layout, changes nothing.
    VolumeGetVolumeDiskExtents,
    /// `IOCTL_EMI_GET_VERSION`.
    EmiGetVersion,
    /// `IOCTL_EMI_GET_METADATA_SIZE`.
    EmiGetMetadataSize,
    /// `IOCTL_EMI_GET_METADATA`.
    EmiGetMetadata,
    /// `IOCTL_EMI_GET_MEASUREMENT`.
    EmiGetMeasurement,
    /// `IOCTL_BATTERY_QUERY_TAG` (0x294040, `FILE_READ_ACCESS`): the tag of the battery in a slot; Perfy passes a
    /// wait of 0 ms (`perfy_win::battery`). Reads the battery class driver's state, changes nothing.
    BatteryQueryTag,
    /// `IOCTL_BATTERY_QUERY_INFORMATION` (0x294044, `FILE_READ_ACCESS`): one information level of a tagged
    /// battery; `perfy_win::battery` names only BatteryInformation, BatteryDeviceName and BatteryManufactureName
    /// (never the unique ID, serial number or manufacture date). The driver reads the firmware's battery data
    /// (ACPI `_BIF`/`_BIX`, HID UPS reports; *inferred*); nothing is written to the battery.
    BatteryQueryInformation,
}

impl ControlCode {
    /// Every allowed code.
    pub const ALL: [ControlCode; 10] = [
        ControlCode::StorageQueryProperty,
        ControlCode::StorageGetDeviceNumber,
        ControlCode::StoragePredictFailure,
        ControlCode::VolumeGetVolumeDiskExtents,
        ControlCode::EmiGetVersion,
        ControlCode::EmiGetMetadataSize,
        ControlCode::EmiGetMetadata,
        ControlCode::EmiGetMeasurement,
        ControlCode::BatteryQueryTag,
        ControlCode::BatteryQueryInformation,
    ];

    /// The `CTL_CODE` value.
    pub fn code(self) -> u32 {
        match self {
            ControlCode::StorageQueryProperty => IOCTL_STORAGE_QUERY_PROPERTY,
            ControlCode::StorageGetDeviceNumber => IOCTL_STORAGE_GET_DEVICE_NUMBER,
            ControlCode::StoragePredictFailure => IOCTL_STORAGE_PREDICT_FAILURE,
            ControlCode::VolumeGetVolumeDiskExtents => IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            ControlCode::EmiGetVersion => IOCTL_EMI_GET_VERSION,
            ControlCode::EmiGetMetadataSize => IOCTL_EMI_GET_METADATA_SIZE,
            ControlCode::EmiGetMetadata => IOCTL_EMI_GET_METADATA,
            ControlCode::EmiGetMeasurement => IOCTL_EMI_GET_MEASUREMENT,
            ControlCode::BatteryQueryTag => IOCTL_BATTERY_QUERY_TAG,
            ControlCode::BatteryQueryInformation => IOCTL_BATTERY_QUERY_INFORMATION,
        }
    }

    /// The allowed code with value `code`, or `None` for any other code.
    pub fn from_code(code: u32) -> Option<ControlCode> {
        Self::ALL.into_iter().find(|c| c.code() == code)
    }
}

/// Longest interface list accepted, in UTF-16 code units.
const MAX_LIST_UNITS: u32 = 1 << 20;

/// Opens a device path (NUL-terminated UTF-16) with `access` (never write access), sharing read and
/// write, without following any creation semantics.
pub fn open(path: &[u16], access: Access) -> Result<OwnedHandle> {
    if path.last() != Some(&0) {
        return Err(Error::Malformed {
            api: "CreateFileW",
            what: "path is not NUL-terminated",
        });
    }
    // SAFETY: `path` is NUL-terminated (checked above) and outlives the call; no security attributes or
    // template handle are passed.
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            access.desired(),
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(Error::last("CreateFileW"));
    }
    // SAFETY: `h` is a valid handle just returned by CreateFileW and owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

/// Synchronous `DeviceIoControl` with an allowed read-only control code, whose output buffer is given to the driver
/// as exactly `out_len` bytes (at most the buffer's capacity); returns the number of bytes written to `out` (also
/// recorded in it). `out_len` is the size of the reply structure the control code documents, never the buffer's
/// capacity rounded up to whole 8-byte words: a driver that checks the size of a structure exactly fails a larger
/// buffer (BC-2939; item 221: the battery class answered `BatteryInformation` with 40 bytes for its 36-byte
/// structure by STATUS_INVALID_BUFFER_SIZE, win32 0x6F8, on a tester's laptop). Every caller states it (item 225).
pub fn ioctl(
    handle: &OwnedHandle,
    code: ControlCode,
    input: &[u8],
    out: &mut AlignedBuf,
    out_len: usize,
) -> Result<usize> {
    let len = u32::try_from(out_len.min(out.capacity())).unwrap_or(u32::MAX);
    device_io_control(handle, code.code(), input, out, len)
}

/// Any control code, for tests that prepare fixtures (for example a reparse point on a file the test
/// created); not compiled outside tests.
#[cfg(test)]
pub(crate) fn ioctl_for_test_fixture(
    handle: &OwnedHandle,
    code: u32,
    input: &[u8],
    out: &mut AlignedBuf,
) -> Result<usize> {
    device_io_control(handle, code, input, out, out.capacity_u32())
}

fn device_io_control(
    handle: &OwnedHandle,
    code: u32,
    input: &[u8],
    out: &mut AlignedBuf,
    out_len: u32,
) -> Result<usize> {
    // Never more than the buffer holds.
    let out_len = out_len.min(out.capacity_u32());
    let in_len = u32::try_from(input.len()).map_err(|_| Error::TooLarge {
        api: "DeviceIoControl",
        needed: input.len(),
    })?;
    let mut returned = 0u32;
    let in_ptr = if input.is_empty() {
        std::ptr::null()
    } else {
        input.as_ptr().cast()
    };
    // SAFETY: the handle is open; the input slice is readable for `in_len` bytes and the output buffer
    // writable for its capacity; both outlive this synchronous call (no OVERLAPPED is passed).
    let ok = unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            code,
            in_ptr,
            in_len,
            out.as_mut_ptr(),
            out_len,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(Error::last("DeviceIoControl"));
    }
    // A driver that reports more than was asked shows no more than was asked (security review of 225).
    let returned = returned.min(out_len) as usize;
    out.set_len(returned);
    Ok(returned)
}

/// Asks Windows to give up the synchronous I/O that `thread` waits in (`CancelSynchronousIo`): a device query of
/// [`ioctl`] or the open of a device then returns `ERROR_OPERATION_ABORTED`, when the driver stack honours the
/// request; a command already at the device returns when the device or the stack's own time-out ends it. True
/// when a request was marked for cancellation; false when the thread waits in no I/O (or has ended), which is
/// not an error. The caller owns the thread and uses it for device queries only: any I/O it is in is given up.
///
/// **The call itself can block**, for as long as the I/O it is to give up: make it from a thread that may be lost,
/// never from one that others depend on. Measured on 2026-12-29 with a synchronous read of a named pipe that
/// nobody writes to: with requests made as the read starts, 18 of 8,341 runs had a request that did not return;
/// the read did not return either, and closing the pipe's other end released both. Of 3,532 runs whose first
/// request came 20 or 200 ms after the read's thread was started, none blocked. Not seen, nor excluded, on a disk.
pub fn cancel_synchronous_io<T>(thread: &std::thread::JoinHandle<T>) -> bool {
    // SAFETY: the handle is the live thread handle owned by `thread` (it has every access to the thread, as
    // `CreateThread` returned it), borrowed for the whole call, however long it blocks; a handle names one thread
    // object, never a later thread that reuses its ID. The call only marks that thread's pending synchronous I/O
    // as cancelled.
    unsafe { CancelSynchronousIo(thread.as_raw_handle()) != 0 }
}

/// Paths (NUL-terminated UTF-16) of the present interfaces of `class`.
pub fn interface_paths(class: &GUID) -> Result<Vec<Vec<u16>>> {
    for _ in 0..3 {
        let mut len = 0u32;
        // SAFETY: `len` is a valid out pointer, `class` a valid GUID; a null device id means all devices.
        let cr = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut len,
                class,
                std::ptr::null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if cr != CR_SUCCESS {
            return Err(Error::cr("CM_Get_Device_Interface_List_SizeW", cr));
        }
        if len > MAX_LIST_UNITS {
            return Err(Error::TooLarge {
                api: "CM_Get_Device_Interface_ListW",
                needed: len as usize,
            });
        }
        let mut units = vec![0u16; (len as usize).max(1)];
        // SAFETY: `units` is writable for `len` code units (at least one) and outlives the call.
        let cr = unsafe {
            CM_Get_Device_Interface_ListW(
                class,
                std::ptr::null(),
                units.as_mut_ptr(),
                len.max(1),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if cr == CR_BUFFER_SMALL {
            continue; // an interface arrived between the two calls
        }
        if cr != CR_SUCCESS {
            return Err(Error::cr("CM_Get_Device_Interface_ListW", cr));
        }
        return Ok(split_multi_sz(&units)
            .into_iter()
            .map(|mut p| {
                p.push(0);
                p
            })
            .collect());
    }
    Err(Error::Malformed {
        api: "CM_Get_Device_Interface_ListW",
        what: "the list kept growing",
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Ioctl::{
        FSCTL_LOCK_VOLUME, FSCTL_SET_REPARSE_POINT, IOCTL_DISK_SET_DRIVE_LAYOUT_EX,
        IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_PROTOCOL_COMMAND, IOCTL_STORAGE_SET_PROPERTY,
    };
    use windows_sys::Win32::System::Power::{
        IOCTL_BATTERY_CHARGING_SOURCE_CHANGE, IOCTL_BATTERY_QUERY_STATUS,
        IOCTL_BATTERY_SET_INFORMATION,
    };

    /// `FILE_WRITE_ACCESS` in the access field (bits 14-15) of a `CTL_CODE`.
    const WRITE_ACCESS_BIT: u32 = 2 << 14;

    /// `ERROR_OPERATION_ABORTED`.
    const ABORTED: i32 = 995;

    #[test]
    fn os_a_thread_that_waits_in_no_io_has_nothing_to_cancel() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        assert!(!cancel_synchronous_io(&thread));
        drop(release);
        thread.join().unwrap();
    }

    /// What a synchronous read of a pipe nobody writes to returned once it was asked to be given up, and whether
    /// a request was marked; `None` when it was still out after `wait`. The requests are made on a thread of
    /// their own, because one can block together with the read (BC-3950); the server end closes as this returns,
    /// which ends both.
    fn a_waiting_read_given_up(
        attempt: u32,
        wait: std::time::Duration,
    ) -> Option<(std::io::Result<usize>, bool)> {
        use crate::pipe::{Pipe, ServerOptions};
        use std::hash::{BuildHasher, Hasher};
        use std::io::Read;
        // A synchronous read (a file handle of the standard library, opened without overlapped I/O) of a pipe
        // whose server never writes: it waits until it is cancelled.
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        let name = format!("perfy-test-cancel-{attempt}-{:016x}", hasher.finish());
        let options = ServerOptions {
            first_instance: true,
            max_instances: 1,
            out_buffer: 512,
            in_buffer: 512,
        };
        let _server = Pipe::create_server(&name, None, &options).unwrap();
        let mut client = std::fs::File::open(format!(r"\\.\pipe\{name}")).unwrap();
        let (tx, given_up) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let thread = std::thread::spawn(move || client.read(&mut [0u8; 1]));
            // The thread may not be in its read yet (a request made before the read cancels nothing of it): ask
            // until the read has returned.
            let mut marked = false;
            while !thread.is_finished() {
                marked |= cancel_synchronous_io(&thread);
                std::thread::yield_now();
            }
            let _ = tx.send((thread.join().unwrap(), marked));
        });
        given_up.recv_timeout(wait).ok()
    }

    /// A request made as the read starts can block with it ([`cancel_synchronous_io`]): another read is tried
    /// then, and the test fails when none of ten is given up.
    #[test]
    fn os_a_synchronous_read_that_waits_is_given_up() {
        let (read, marked) = (0..10)
            .find_map(|n| a_waiting_read_given_up(n, std::time::Duration::from_secs(2)))
            .expect("none of ten reads was given up");
        assert!(marked, "a request was marked for cancellation");
        let error = read.unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ABORTED), "{error}");
    }

    /// Regression (SG1-F16, BC-27): codes that write to a device, a volume or a file system are not in
    /// the allow-list, so `ioctl` cannot send them (it takes a `ControlCode`, not a number).
    #[test]
    fn write_capable_control_codes_are_refused() {
        let writes = [
            FSCTL_SET_REPARSE_POINT,
            FSCTL_LOCK_VOLUME,
            IOCTL_DISK_SET_DRIVE_LAYOUT_EX,
            IOCTL_DISK_UPDATE_PROPERTIES,
            IOCTL_STORAGE_PROTOCOL_COMMAND,
            IOCTL_STORAGE_SET_PROPERTY,
            0x0004_D02C, // IOCTL_ATA_PASS_THROUGH (ntddscsi.h)
            0x0004_D004, // IOCTL_SCSI_PASS_THROUGH (ntddscsi.h)
            IOCTL_BATTERY_SET_INFORMATION,
            IOCTL_BATTERY_CHARGING_SOURCE_CHANGE,
        ];
        for code in writes {
            assert_eq!(ControlCode::from_code(code), None, "{code:#010x}");
        }
        // LAP-T9: the battery status comes from the power manager in v1, never from the battery driver.
        assert_eq!(ControlCode::from_code(IOCTL_BATTERY_QUERY_STATUS), None);
    }

    /// The two battery codes have the values of laptop.md section 3 (windows-sys 0.61.2) and read access only.
    #[test]
    fn the_battery_codes_are_the_read_only_tag_and_information_queries() {
        assert_eq!(ControlCode::BatteryQueryTag.code(), 0x0029_4040);
        assert_eq!(ControlCode::BatteryQueryInformation.code(), 0x0029_4044);
        assert_eq!(
            IOCTL_BATTERY_SET_INFORMATION & WRITE_ACCESS_BIT,
            WRITE_ACCESS_BIT
        );
    }

    #[test]
    fn every_allowed_code_round_trips_and_needs_no_write_access() {
        for c in ControlCode::ALL {
            assert_eq!(ControlCode::from_code(c.code()), Some(c));
            assert_eq!(c.code() & WRITE_ACCESS_BIT, 0, "{c:?}");
        }
        let mut codes: Vec<u32> = ControlCode::ALL.iter().map(|c| c.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), ControlCode::ALL.len(), "distinct codes");
    }

    #[test]
    fn handles_are_never_opened_for_writing() {
        for a in [Access::Query, Access::Read] {
            assert_eq!(a.desired() & !GENERIC_READ, 0, "{a:?}");
        }
    }

    /// BC-2630 (the class of N4-GPUCAP-07, DEC-107): `DeviceIoControl` is called once, in `device_io_control`,
    /// which only `ioctl` (a code of the [`ControlCode`] allow-list) and the test-only fixture helper call. No
    /// other file of the crate calls it, so a write-capable control code cannot bypass the allow-list. (The
    /// needles are built from two parts so that this test does not match itself.)
    #[test]
    fn device_io_control_is_reached_only_through_the_allow_list() {
        let api = ["DeviceIo", "Control("].concat();
        let helper = ["device_io", "_control("].concat();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut dirs, mut calls) = (vec![root.clone()], Vec::new());
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|x| x == "rs") {
                    let n = std::fs::read_to_string(&path)
                        .unwrap()
                        .matches(api.as_str())
                        .count();
                    if n > 0 {
                        let name = path.strip_prefix(&root).unwrap().to_string_lossy();
                        calls.push((name.into_owned(), n));
                    }
                }
            }
        }
        assert_eq!(calls, [("device.rs".to_owned(), 1)], "calls of {api}");
        let device = include_str!("device.rs");
        assert_eq!(
            device.matches(helper.as_str()).count(),
            3,
            "the function, `ioctl` and the test-only fixture helper"
        );
        // `ioctl` passes an allowed `ControlCode` only, with the length its caller states (BC-2939).
        assert!(device.contains(&format!("{helper}handle, code.code(), input, out, len)")));
        assert!(device.contains("#[cfg(test)]\npub(crate) fn ioctl_for_test_fixture("));
    }
}
