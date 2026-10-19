//! The numeric file version (`VS_FIXEDFILEINFO`) of a PE image, read from the image bytes.
//!
//! The vendor loader reads the version from the same bytes it hashed through the held handle, rather
//! than with `GetFileVersionInfoW`, which opens the file again by path. Every read is bounded: a short
//! or hostile image yields `None`, never a panic. The `FileVersion` string is display only and not read.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{slice_at, u16_at, u32_at};
use std::fmt;

/// `a.b.c.d` from `dwFileVersionMS` / `dwFileVersionLS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileVersion(pub [u16; 4]);

impl FileVersion {
    pub fn from_ms_ls(ms: u32, ls: u32) -> Self {
        let hi = |v: u32| u16::try_from(v >> 16).unwrap_or(0);
        let lo = |v: u32| u16::try_from(v & 0xFFFF).unwrap_or(0);
        Self([hi(ms), lo(ms), hi(ls), lo(ls)])
    }
}

impl fmt::Display for FileVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

const RT_VERSION: u32 = 16;
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;
const MAX_SECTIONS: u16 = 96;
const MAX_ENTRIES: usize = 4096;

struct Section {
    va: u32,
    raw_size: u32,
    raw_ptr: u32,
}

/// File offset of `rva` and how many bytes of the section's raw data follow it.
fn rva_to_offset(sections: &[Section], rva: u32) -> Option<(usize, usize)> {
    sections.iter().find_map(|s| {
        let delta = rva.checked_sub(s.va)?;
        if delta >= s.raw_size {
            return None;
        }
        let off = s.raw_ptr.checked_add(delta)?;
        Some((
            usize::try_from(off).ok()?,
            usize::try_from(s.raw_size.checked_sub(delta)?).ok()?,
        ))
    })
}

/// Entry `(name_or_id, offset_to_data)` of a resource directory at `dir` (relative to the resource
/// section start `rs`) whose integer id is `want`, or the first entry if `want` is `None`.
fn find_entry(b: &[u8], rs: usize, dir: usize, want: Option<u32>) -> Option<u32> {
    let base = rs.checked_add(dir)?;
    let named = usize::from(u16_at(b, base.checked_add(12)?)?);
    let ids = usize::from(u16_at(b, base.checked_add(14)?)?);
    let total = named.checked_add(ids)?;
    if total > MAX_ENTRIES {
        return None;
    }
    for i in 0..total {
        let e = base.checked_add(16)?.checked_add(i.checked_mul(8)?)?;
        let name = u32_at(b, e)?;
        let data = u32_at(b, e.checked_add(4)?)?;
        match want {
            None => return Some(data),
            Some(id) if name & 0x8000_0000 == 0 && name == id => return Some(data),
            _ => {}
        }
    }
    None
}

/// Offsets of the optional header and of the section table.
struct Headers {
    /// Start of the data directories, and how many there are.
    dirs: usize,
    n_dirs: u32,
    /// Start of the section table, and how many sections there are.
    table: usize,
    n_sections: u16,
}

fn headers(b: &[u8]) -> Option<Headers> {
    if slice_at(b, 0, 2)? != b"MZ" {
        return None;
    }
    let pe = usize::try_from(u32_at(b, 0x3C)?).ok()?;
    if slice_at(b, pe, 4)? != b"PE\0\0" {
        return None;
    }
    let coff = pe.checked_add(4)?;
    let n_sections = u16_at(b, coff.checked_add(2)?)?;
    if n_sections > MAX_SECTIONS {
        return None;
    }
    let opt_size = usize::from(u16_at(b, coff.checked_add(16)?)?);
    let opt = coff.checked_add(20)?;
    let (n_dirs_off, dirs_off) = match u16_at(b, opt)? {
        0x10B => (92usize, 96usize),
        0x20B => (108, 112),
        _ => return None,
    };
    Some(Headers {
        dirs: opt.checked_add(dirs_off)?,
        n_dirs: u32_at(b, opt.checked_add(n_dirs_off)?)?,
        table: opt.checked_add(opt_size)?,
        n_sections,
    })
}

/// `(address, size)` of data directory `index`, if the image has that many.
fn data_directory(b: &[u8], h: &Headers, index: u32) -> Option<(u32, u32)> {
    if index >= h.n_dirs {
        return None;
    }
    let at = h
        .dirs
        .checked_add(usize::try_from(index).ok()?.checked_mul(8)?)?;
    Some((u32_at(b, at)?, u32_at(b, at.checked_add(4)?)?))
}

const IMAGE_DIRECTORY_ENTRY_RESOURCE: u32 = 2;
/// The file version of a PE image, or `None` if it has no well-formed version resource.
pub fn file_version(b: &[u8]) -> Option<FileVersion> {
    let h = headers(b)?;
    let (res_rva, _) = data_directory(b, &h, IMAGE_DIRECTORY_ENTRY_RESOURCE)?;
    let (table, n_sections) = (h.table, h.n_sections);
    if res_rva == 0 {
        return None;
    }
    let mut sections = Vec::with_capacity(usize::from(n_sections));
    for i in 0..usize::from(n_sections) {
        let s = table.checked_add(i.checked_mul(40)?)?;
        sections.push(Section {
            va: u32_at(b, s.checked_add(12)?)?,
            raw_size: u32_at(b, s.checked_add(16)?)?,
            raw_ptr: u32_at(b, s.checked_add(20)?)?,
        });
    }
    let (rs, _) = rva_to_offset(&sections, res_rva)?;

    // Type RT_VERSION -> first name -> first language -> data entry.
    let mut entry = find_entry(b, rs, 0, Some(RT_VERSION))?;
    for _ in 0..2 {
        if entry & 0x8000_0000 == 0 {
            return None;
        }
        let dir = usize::try_from(entry & 0x7FFF_FFFF).ok()?;
        entry = find_entry(b, rs, dir, None)?;
    }
    if entry & 0x8000_0000 != 0 {
        return None;
    }
    let data_entry = rs.checked_add(usize::try_from(entry).ok()?)?;
    let data_rva = u32_at(b, data_entry)?;
    let data_size = usize::try_from(u32_at(b, data_entry.checked_add(4)?)?).ok()?;
    let (data_off, avail) = rva_to_offset(&sections, data_rva)?;
    let vi = slice_at(b, data_off, data_size.min(avail))?;

    // VS_VERSIONINFO: wLength, wValueLength, wType, L"VS_VERSION_INFO\0", padding to 4, value.
    let value_len = usize::from(u16_at(vi, 2)?);
    let key: Vec<u8> = "VS_VERSION_INFO\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    if slice_at(vi, 6, key.len())? != key.as_slice() || value_len < 52 {
        return None;
    }
    let ffi = 6usize.checked_add(key.len())?.next_multiple_of(4);
    if u32_at(vi, ffi)? != VS_FFI_SIGNATURE {
        return None;
    }
    Some(FileVersion::from_ms_ls(
        u32_at(vi, ffi.checked_add(8)?)?,
        u32_at(vi, ffi.checked_add(12)?)?,
    ))
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    fn system32(name: &str) -> std::path::PathBuf {
        std::path::Path::new(&std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(name)
    }

    /// Oracle: the versions Windows PowerShell reports (`FileVersionInfo` file parts). Not
    /// `GetFileVersionInfoW` in this process: the test executable has no compatibility manifest, so
    /// Windows applies its version lie to OS files (version.dll reads 6.2 instead of 10.0).
    fn powershell_versions(paths: &[std::path::PathBuf]) -> Vec<String> {
        let list = paths
            .iter()
            .map(|p| format!("'{}'", p.display()))
            .collect::<Vec<_>>()
            .join(",");
        let script = format!(
            "foreach ($p in @({list})) {{ $v = (Get-Item -LiteralPath $p).VersionInfo; \
             '{{0}}.{{1}}.{{2}}.{{3}}' -f $v.FileMajorPart, $v.FileMinorPart, $v.FileBuildPart, $v.FilePrivatePart }}"
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn versions_match_windows_powershell() {
        let names = [
            "version.dll",
            "kernel32.dll",
            "ntdll.dll",
            "wintrust.dll",
            "vcruntime140.dll",
            "notepad.exe",
        ];
        let paths: Vec<_> = names.iter().map(|n| system32(n)).collect();
        let ours: Vec<String> = paths
            .iter()
            .map(|p| {
                file_version(&std::fs::read(p).unwrap())
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            })
            .collect();
        assert!(ours.iter().all(|v| !v.is_empty()), "{ours:?}");
        assert_eq!(ours, powershell_versions(&paths));
    }

    #[test]
    fn an_image_without_version_resource_has_none() {
        // The test executable itself carries no version resource.
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(file_version(&exe), None);
        assert_eq!(file_version(b"not a PE image"), None);
    }

    #[test]
    fn truncations_and_corruptions_never_panic() {
        let bytes = std::fs::read(system32("version.dll")).unwrap();
        let mut cuts: Vec<usize> = (0..2048).collect();
        cuts.extend((2048..bytes.len()).step_by(997));
        for cut in cuts {
            let _ = file_version(&bytes[..cut]);
        }
        perfy_testkit::check("peversion-corrupt", 3_000, |rng, _| {
            let mut b = bytes.clone();
            for _ in 0..(1 + rng.below(8)) {
                let span = if rng.chance(0.5) { 4096 } else { b.len() };
                let i = rng.below(b.len().min(span) as u64) as usize;
                b[i] = rng.next_u64() as u8;
            }
            let _ = file_version(&b);
            Ok(())
        });
    }

    #[test]
    fn display_is_dotted() {
        assert_eq!(
            FileVersion::from_ms_ls(0x0003_0001, 0x0001_1566).to_string(),
            "3.1.1.5478"
        );
    }
}
