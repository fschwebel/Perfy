//! HID devices (M9.8, sensors.md §11): the NZXT Kraken cooler's vendor-defined HID interface, read in the reader's
//! agent without a driver.
//!
//! - [`find`] lists the present HID interfaces of one vendor and product: each is opened with no access right
//!   (enough for the attributes and the capabilities) and closed again.
//! - [`HidDevice::open`] opens one interface for reading only (`GENERIC_READ`): the cooler sends its status reports
//!   by itself, and Perfy sends nothing to a HID device (gate item SG5-06, SG5-F07). This module has no write,
//!   output-report, feature-report or `DeviceIoControl` call (a source scan in `perfy-agent` `cooler.rs` checks it).
//! - [`HidDevice::read`] waits a bounded time for one input report. A timed-out read is cancelled and waited for
//!   before the call returns, so the buffer is never in use afterwards.
//!
//! Reports keep the report ID byte first, as Windows passes them.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_until_nul;
use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    GUID_DEVINTERFACE_HID, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData,
    HidD_GetAttributes, HidD_GetPreparsedData, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, GENERIC_READ, GetLastError, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// Longest report accepted, in bytes (full-speed USB HID reports are at most 64 bytes plus the report ID).
pub const MAX_REPORT: usize = 1024;
/// Longest wait of one read.
pub const MAX_WAIT: Duration = Duration::from_secs(5);

/// One present HID interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidInfo {
    /// The interface path, NUL-terminated UTF-16.
    pub path: Vec<u16>,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version: u16,
    /// The top-level collection's usage page and usage (0xFF00 and up: vendor-defined).
    pub usage_page: u16,
    pub usage: u16,
    /// Report lengths including the report ID byte (0 when the interface has no report of that kind).
    pub input_len: u16,
    pub output_len: u16,
    pub feature_len: u16,
}

impl HidInfo {
    /// The path as text (for logs; it holds the device instance, no user data).
    pub fn path_text(&self) -> String {
        wide_until_nul(&self.path)
    }
}

/// Opens `path` with the access `access` (0: attributes only), sharing read and write.
fn open_path(path: &[u16], access: u32, flags: u32) -> Result<OwnedHandle> {
    if path.last() != Some(&0) {
        return Err(Error::Malformed {
            api: "CreateFileW",
            what: "path not NUL-terminated",
        });
    }
    // SAFETY: `path` is NUL-terminated and outlives the call; no security attributes or template.
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(Error::last("CreateFileW"));
    }
    // SAFETY: `h` is a fresh, valid handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

/// The attributes and capabilities of the interface at `path`, opened with no access right.
fn query(path: Vec<u16>) -> Result<HidInfo> {
    let h = open_path(&path, 0, 0)?;
    let mut attributes = HIDD_ATTRIBUTES {
        Size: u32::try_from(size_of::<HIDD_ATTRIBUTES>()).unwrap_or(0),
        VendorID: 0,
        ProductID: 0,
        VersionNumber: 0,
    };
    // SAFETY: the handle is an open HID interface; `attributes` is writable with its size set.
    if !unsafe { HidD_GetAttributes(h.as_raw_handle(), &mut attributes) } {
        return Err(Error::last("HidD_GetAttributes"));
    }
    let mut preparsed: PHIDP_PREPARSED_DATA = 0;
    // SAFETY: the handle is an open HID interface; `preparsed` is a valid out pointer.
    if !unsafe { HidD_GetPreparsedData(h.as_raw_handle(), &mut preparsed) } {
        return Err(Error::last("HidD_GetPreparsedData"));
    }
    // SAFETY: HIDP_CAPS is plain data; zero is a valid value of every field.
    let mut caps: HIDP_CAPS = unsafe { std::mem::zeroed() };
    // SAFETY: `preparsed` came from HidD_GetPreparsedData; `caps` is writable.
    let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
    // SAFETY: `preparsed` came from HidD_GetPreparsedData and is freed once.
    unsafe { HidD_FreePreparsedData(preparsed) };
    if status != HIDP_STATUS_SUCCESS {
        return Err(Error::nt("HidP_GetCaps", status));
    }
    Ok(HidInfo {
        path,
        vendor_id: attributes.VendorID,
        product_id: attributes.ProductID,
        version: attributes.VersionNumber,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_len: caps.InputReportByteLength,
        output_len: caps.OutputReportByteLength,
        feature_len: caps.FeatureReportByteLength,
    })
}

/// The present HID interfaces of `vendor_id` whose product is one of `product_ids`, in the order Windows lists them
/// (an interface that cannot be queried is left out).
pub fn find(vendor_id: u16, product_ids: &[u16]) -> Result<Vec<HidInfo>> {
    let mut out = Vec::new();
    for path in crate::device::interface_paths(&GUID_DEVINTERFACE_HID)? {
        let Ok(info) = query(path) else { continue };
        if info.vendor_id == vendor_id && product_ids.contains(&info.product_id) {
            out.push(info);
        }
    }
    Ok(out)
}

/// An open HID interface (overlapped, read access only).
#[derive(Debug)]
pub struct HidDevice {
    handle: OwnedHandle,
    event: OwnedHandle,
    input_len: usize,
}

/// How a read ended.
enum Transfer {
    Done(usize),
    TimedOut,
}

impl HidDevice {
    /// Opens the interface for reading only (`GENERIC_READ`).
    pub fn open(info: &HidInfo) -> Result<HidDevice> {
        let input_len = usize::from(info.input_len);
        if input_len > MAX_REPORT {
            return Err(Error::Malformed {
                api: "HidP_GetCaps",
                what: "report longer than MAX_REPORT",
            });
        }
        let handle = open_path(&info.path, GENERIC_READ, FILE_FLAG_OVERLAPPED)?;
        // SAFETY: no security attributes, manual reset, not signalled, no name.
        let e = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if e.is_null() {
            return Err(Error::last("CreateEventW"));
        }
        Ok(HidDevice {
            handle,
            // SAFETY: `e` is a fresh, valid event handle that nothing else owns.
            event: unsafe { OwnedHandle::from_raw_handle(e) },
            input_len,
        })
    }

    /// Runs one overlapped read into `buf`, waiting at most `timeout`; a timed-out read is cancelled and its
    /// completion waited for, so `buf` is free when this returns.
    fn transfer(&mut self, buf: &mut [u8], timeout: Duration) -> Result<Transfer> {
        // SAFETY: OVERLAPPED is plain data; zero is its initial state.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.event.as_raw_handle();
        let len = u32::try_from(buf.len()).unwrap_or(0);
        let mut done = 0u32;
        let h = self.handle.as_raw_handle();
        // SAFETY: `buf` is writable for `len` bytes and, with `ov`, stays alive until the read completed (this
        // function waits for the completion on every path).
        let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), len, std::ptr::null_mut(), &mut ov) };
        if ok == 0 {
            // SAFETY: no arguments; reads the last error of the failed call.
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return Err(Error::win32("ReadFile", code));
            }
            let ms = u32::try_from(timeout.min(MAX_WAIT).as_millis()).unwrap_or(u32::MAX);
            // SAFETY: the event is a live handle.
            let w = unsafe { WaitForSingleObject(self.event.as_raw_handle(), ms) };
            if w == WAIT_TIMEOUT {
                // SAFETY: `ov` names the transfer started above on this handle.
                unsafe { CancelIoEx(h, &ov) };
            } else if w != WAIT_OBJECT_0 {
                // SAFETY: as above; the transfer must not outlive `buf`.
                unsafe { CancelIoEx(h, &ov) };
            }
        }
        // SAFETY: `ov` names the transfer on this handle; bWait = TRUE waits for its completion (or cancellation).
        let got = unsafe { GetOverlappedResult(h, &ov, &mut done, 1) };
        if got == 0 {
            // SAFETY: no arguments; reads the last error of the failed call.
            let code = unsafe { GetLastError() };
            if code == ERROR_OPERATION_ABORTED {
                return Ok(Transfer::TimedOut);
            }
            return Err(Error::win32("GetOverlappedResult", code));
        }
        Ok(Transfer::Done(usize::try_from(done).unwrap_or(0)))
    }

    /// One input report (report ID byte first), or `None` when none arrived within `timeout`.
    pub fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        if self.input_len == 0 {
            return Err(Error::Unsupported {
                api: "ReadFile",
                what: "the interface has no input report",
            });
        }
        let mut buf = vec![0u8; self.input_len];
        match self.transfer(&mut buf, timeout)? {
            Transfer::Done(n) => {
                buf.truncate(n);
                Ok(Some(buf))
            }
            Transfer::TimedOut => Ok(None),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// The HID interfaces of this machine are listed and queried without error; none of them is opened for
    /// reading or writing.
    #[test]
    fn os_hid_interfaces_are_listed_with_their_capabilities() {
        let all: Vec<HidInfo> = crate::device::interface_paths(&GUID_DEVINTERFACE_HID)
            .unwrap()
            .into_iter()
            .filter_map(|p| query(p).ok())
            .collect();
        for i in &all {
            assert!(usize::from(i.input_len) <= MAX_REPORT, "{i:?}");
        }
        assert!(find(0xFFFF, &[0xFFFF]).unwrap().is_empty());
        assert!(
            find(0x1E71, &[]).unwrap().is_empty(),
            "no product, no match"
        );
    }

    /// M9.8 live, read-only probe of the NZXT Kraken (vendor 1E71, a product ID of the models Perfy reads,
    /// `perfy_model::board::kraken::MODELS`) of the PC the hardware tier runs on: its vendor interface and report
    /// lengths, then up to 3 s of input reports read passively (nothing is written to the cooler).
    #[test]
    fn hw_the_cooler_interface_is_found_and_read_passively() {
        let found = find(0x1E71, &[0x300E, 0x300C, 0x3012, 0x3014, 0x3008]).unwrap();
        println!("kraken interfaces: {}", found.len());
        for i in &found {
            println!(
                "  usage page {:#06x} usage {:#06x} input {} output {} feature {} version {:#06x}",
                i.usage_page, i.usage, i.input_len, i.output_len, i.feature_len, i.version
            );
        }
        let vendor = found.iter().find(|i| i.usage_page >= 0xFF00).unwrap();
        let mut d = HidDevice::open(vendor).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(3);
        let mut reports = 0;
        while std::time::Instant::now() < end {
            if let Some(r) = d.read(Duration::from_millis(500)).unwrap() {
                reports += 1;
                // Only the message type and the status fields (bytes 15-26): bytes 2-14 are not decoded and
                // could identify the unit, so they are never printed.
                let hex = |range: std::ops::Range<usize>| -> String {
                    r.get(range)
                        .unwrap_or(&[])
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                println!(
                    "  report {} bytes: {} .. {}",
                    r.len(),
                    hex(0..2),
                    hex(15..27)
                );
            }
        }
        println!("  {reports} unsolicited report(s) in 3 s");
    }
}
