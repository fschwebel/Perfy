//! SMBIOS through `GetSystemFirmwareTable('RSMB')` (docs/design/sensors.md section 12).
//!
//! The parser splits the table into structures (formatted area + string set) and offers typed field
//! access. Serial numbers, asset tags and the system UUID live in the same structures: callers read
//! only the fields they need, and nothing here reads those identifiers on purpose.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{slice_at, u8_at, u16_at, u32_at, u64_at};
use crate::error::{Error, Result};
use windows_sys::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};

/// Largest table accepted.
const MAX_TABLE: u32 = 1 << 20;
/// `RawSMBIOSData` header: Used20CallingMethod, major, minor, DMI revision, Length (u32).
const RAW_HEADER: usize = 8;
/// SMBIOS end-of-table structure type.
const END_OF_TABLE: u8 = 127;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Structure {
    pub kind: u8,
    pub handle: u16,
    /// The formatted area, header included (so offsets match the specification tables).
    pub formatted: Vec<u8>,
    pub strings: Vec<String>,
}

impl Structure {
    pub fn byte(&self, off: usize) -> Option<u8> {
        u8_at(&self.formatted, off)
    }

    pub fn word(&self, off: usize) -> Option<u16> {
        u16_at(&self.formatted, off)
    }

    pub fn dword(&self, off: usize) -> Option<u32> {
        u32_at(&self.formatted, off)
    }

    pub fn qword(&self, off: usize) -> Option<u64> {
        u64_at(&self.formatted, off)
    }

    /// The string whose 1-based number is stored at `off` (`None` for 0 or a missing string).
    pub fn string(&self, off: usize) -> Option<&str> {
        let n = self.byte(off)? as usize;
        self.strings.get(n.checked_sub(1)?).map(String::as_str)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub major: u8,
    pub minor: u8,
    pub structures: Vec<Structure>,
}

impl Table {
    pub fn of_kind(&self, kind: u8) -> impl Iterator<Item = &Structure> {
        self.structures.iter().filter(move |s| s.kind == kind)
    }
}

const BAD: Error = Error::Malformed {
    api: "GetSystemFirmwareTable",
    what: "SMBIOS structure out of bounds",
};

/// Parses a `RawSMBIOSData` buffer.
pub fn parse(raw: &[u8]) -> Result<Table> {
    let major = u8_at(raw, 1).ok_or(BAD)?;
    let minor = u8_at(raw, 2).ok_or(BAD)?;
    let len = u32_at(raw, 4).ok_or(BAD)? as usize;
    let data = slice_at(raw, RAW_HEADER, len).ok_or(BAD)?;
    let mut structures = Vec::new();
    let mut at = 0usize;
    while at.checked_add(4).ok_or(BAD)? <= data.len() {
        let kind = u8_at(data, at).ok_or(BAD)?;
        let flen = u8_at(data, at.checked_add(1).ok_or(BAD)?).ok_or(BAD)? as usize;
        if flen < 4 {
            return Err(BAD);
        }
        let handle = u16_at(data, at.checked_add(2).ok_or(BAD)?).ok_or(BAD)?;
        let formatted = slice_at(data, at, flen).ok_or(BAD)?.to_vec();
        let mut pos = at.checked_add(flen).ok_or(BAD)?;
        let mut strings = Vec::new();
        // String set: NUL-terminated strings, ended by an extra NUL (two NULs when there is none).
        if u8_at(data, pos).ok_or(BAD)? == 0 {
            pos = pos.checked_add(2).ok_or(BAD)?;
        } else {
            loop {
                let tail = data.get(pos..).ok_or(BAD)?;
                let end = tail.iter().position(|&c| c == 0).ok_or(BAD)?;
                let s = tail.get(..end).ok_or(BAD)?;
                if s.is_empty() {
                    pos = pos.checked_add(1).ok_or(BAD)?;
                    break;
                }
                strings.push(String::from_utf8_lossy(s).trim().to_owned());
                pos = pos
                    .checked_add(end)
                    .and_then(|p| p.checked_add(1))
                    .ok_or(BAD)?;
            }
        }
        if pos > data.len() {
            return Err(BAD);
        }
        structures.push(Structure {
            kind,
            handle,
            formatted,
            strings,
        });
        if kind == END_OF_TABLE {
            break;
        }
        at = pos;
    }
    Ok(Table {
        major,
        minor,
        structures,
    })
}

/// The raw SMBIOS table of this machine.
pub fn raw_table() -> Result<Vec<u8>> {
    // SAFETY: a null buffer with size 0 asks for the required size.
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
    if size == 0 {
        return Err(Error::last("GetSystemFirmwareTable"));
    }
    if size > MAX_TABLE {
        return Err(Error::TooLarge {
            api: "GetSystemFirmwareTable",
            needed: size as usize,
        });
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` is writable for `size` bytes and outlives the call.
    let written = unsafe { GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr(), size) };
    if written == 0 || written > size {
        return Err(Error::last("GetSystemFirmwareTable"));
    }
    buf.truncate(written as usize);
    Ok(buf)
}

pub fn table() -> Result<Table> {
    parse(&raw_table()?)
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;

    fn raw(structs: &[(u8, Vec<u8>, &[&str])]) -> Vec<u8> {
        let mut data = Vec::new();
        for (kind, extra, strings) in structs {
            data.push(*kind);
            data.push((4 + extra.len()) as u8);
            data.extend([0x10, 0x00]);
            data.extend(extra);
            if strings.is_empty() {
                data.extend([0, 0]);
            } else {
                for s in *strings {
                    data.extend(s.as_bytes());
                    data.push(0);
                }
                data.push(0);
            }
        }
        let mut out = vec![0, 3, 8, 0];
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn structures_strings_and_fields() {
        let t = parse(&raw(&[
            (0, vec![1, 2, 0, 0, 3], &["Vendor", "1.A50", "05/01/2026"]),
            (17, vec![0, 0, 0, 0], &[]),
            (127, vec![], &[]),
            (4, vec![9], &["after end"]),
        ]))
        .unwrap();
        assert_eq!((t.major, t.minor), (3, 8));
        assert_eq!(t.structures.len(), 3, "parsing stops at type 127");
        let bios = t.of_kind(0).next().unwrap();
        assert_eq!(bios.string(4), Some("Vendor"));
        assert_eq!(bios.string(5), Some("1.A50"));
        assert_eq!(bios.string(6), None, "string number 0");
        assert_eq!(bios.string(8), Some("05/01/2026"));
        assert!(t.of_kind(17).next().unwrap().strings.is_empty());
    }

    #[test]
    fn truncated_strings_and_short_headers_are_errors() {
        let mut r = raw(&[(0, vec![1], &["abc"])]);
        r.truncate(r.len() - 2);
        let len = (r.len() - 8) as u32;
        r[4..8].copy_from_slice(&len.to_le_bytes());
        assert!(parse(&r).is_err());
        let mut h = raw(&[(0, vec![], &[])]);
        h[9] = 2;
        assert!(parse(&h).is_err());
    }

    #[test]
    fn smbios_survives_arbitrary_bytes() {
        check("smbios-arbitrary", 3000, |rng, _| {
            let n = rng.below(600) as usize;
            let mut b = rng.bytes(n);
            if b.len() >= 8 {
                let len = (b.len() - 8) as u32;
                b[4..8].copy_from_slice(&len.to_le_bytes());
            }
            let _ = parse(&b);
            Ok(())
        });
    }

    #[test]
    fn slow_smbios_campaign() {
        check("smbios-campaign", 1_000_000, |rng, _| {
            let mut b = raw(&[(0, vec![1, 2, 3], &["a", "b"]), (17, vec![1; 30], &["x"])]);
            let at = 8 + rng.below((b.len() - 8) as u64) as usize;
            b[at] = rng.below(256) as u8;
            let _ = parse(&b);
            Ok(())
        });
    }

    #[test]
    fn os_table_has_bios_and_processor_structures() {
        let t = table().unwrap();
        assert!(t.major >= 2);
        assert!(t.of_kind(0).next().is_some());
        assert!(t.of_kind(4).next().is_some());
    }
}
