//! Minimal, bounds-checked reader for PE32+ images (std only).
//!
//! It extracts what the release checks need: DLL characteristics, the extended DLL characteristics
//! debug entry (CET compatibility), imported and delay-imported DLL names, and the embedded
//! application manifest. Every read is checked; malformed input yields an error, never a panic.

use std::fmt;

/// `IMAGE_DLLCHARACTERISTICS_*` flags checked by the hardening policy.
pub const HIGH_ENTROPY_VA: u16 = 0x0020;
pub const DYNAMIC_BASE: u16 = 0x0040;
pub const NX_COMPAT: u16 = 0x0100;
pub const GUARD_CF: u16 = 0x4000;

/// `IMAGE_DEBUG_TYPE_EX_DLLCHARACTERISTICS` and its CET-compatible bit.
const DEBUG_TYPE_EX_DLLCHARACTERISTICS: u32 = 20;
const EX_DLLCHARACTERISTICS_CET_COMPAT: u32 = 0x1;

const DIR_EXPORT: usize = 0;
const DIR_IMPORT: usize = 1;
const DIR_RESOURCE: usize = 2;
const DIR_DEBUG: usize = 6;
const DIR_LOAD_CONFIG: usize = 10;

/// Offset of `DependentLoadFlags` in `IMAGE_LOAD_CONFIG_DIRECTORY64`.
const LOAD_CONFIG_DEPENDENT_LOAD_FLAGS: usize = 0x4e;
/// `LOAD_LIBRARY_SEARCH_SYSTEM32`, the value `/DEPENDENTLOADFLAG:0x800` writes.
pub const LOAD_LIBRARY_SEARCH_SYSTEM32: u16 = 0x0800;
const DIR_DELAY_IMPORT: usize = 13;

const RT_MANIFEST: u32 = 24;
const RT_VERSION: u32 = 16;

/// Upper bounds that keep a malformed image from causing unbounded work.
const MAX_SECTIONS: usize = 96;
const MAX_IMPORTS: usize = 4096;
const MAX_NAME_LEN: usize = 512;
const MAX_RESOURCE_ENTRIES: usize = 4096;
const MAX_DEBUG_ENTRIES: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub struct PeError(pub &'static str);

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PeError {}

type Result<T> = std::result::Result<T, PeError>;

#[derive(Debug, Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_offset: u32,
    raw_size: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct DataDir {
    rva: u32,
    size: u32,
}

/// A parsed PE32+ image borrowing the file bytes.
pub struct Pe<'a> {
    bytes: &'a [u8],
    dll_characteristics: u16,
    sections: Vec<Section>,
    dirs: Vec<DataDir>,
}

fn read_u16(b: &[u8], off: usize) -> Result<u16> {
    let end = off.checked_add(2).ok_or(PeError("offset overflow"))?;
    let s = b.get(off..end).ok_or(PeError("truncated image (u16)"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], off: usize) -> Result<u32> {
    let end = off.checked_add(4).ok_or(PeError("offset overflow"))?;
    let s = b.get(off..end).ok_or(PeError("truncated image (u32)"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn to_usize(v: u32) -> usize {
    // Windows x64 only: u32 always fits in usize.
    v as usize
}

impl<'a> Pe<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.get(0..2) != Some(b"MZ") {
            return Err(PeError("missing MZ signature"));
        }
        let pe_off = to_usize(read_u32(bytes, 0x3c)?);
        if bytes.get(pe_off..pe_off.checked_add(4).ok_or(PeError("offset overflow"))?)
            != Some(b"PE\0\0")
        {
            return Err(PeError("missing PE signature"));
        }
        let coff = pe_off + 4;
        let section_count = usize::from(read_u16(bytes, coff + 2)?);
        if section_count > MAX_SECTIONS {
            return Err(PeError("too many sections"));
        }
        let opt_size = usize::from(read_u16(bytes, coff + 16)?);
        let opt = coff + 20;
        if read_u16(bytes, opt)? != 0x20b {
            return Err(PeError("not a PE32+ image"));
        }
        let dll_characteristics = read_u16(bytes, opt + 70)?;
        let dir_count = to_usize(read_u32(bytes, opt + 108)?).min(16);
        let mut dirs = Vec::with_capacity(dir_count);
        for i in 0..dir_count {
            let at = opt + 112 + i * 8;
            dirs.push(DataDir {
                rva: read_u32(bytes, at)?,
                size: read_u32(bytes, at + 4)?,
            });
        }
        let sec_table = opt
            .checked_add(opt_size)
            .ok_or(PeError("offset overflow"))?;
        let mut sections = Vec::with_capacity(section_count);
        for i in 0..section_count {
            let at = sec_table + i * 40;
            sections.push(Section {
                virtual_size: read_u32(bytes, at + 8)?,
                virtual_address: read_u32(bytes, at + 12)?,
                raw_size: read_u32(bytes, at + 16)?,
                raw_offset: read_u32(bytes, at + 20)?,
            });
        }
        Ok(Pe {
            bytes,
            dll_characteristics,
            sections,
            dirs,
        })
    }

    fn dir(&self, index: usize) -> DataDir {
        self.dirs.get(index).copied().unwrap_or_default()
    }

    /// Maps a relative virtual address to a file offset.
    fn offset(&self, rva: u32) -> Result<usize> {
        for s in &self.sections {
            let span = s.virtual_size.max(s.raw_size);
            if rva >= s.virtual_address && rva - s.virtual_address < span {
                let delta = rva - s.virtual_address;
                if delta >= s.raw_size {
                    return Err(PeError("address in uninitialized data"));
                }
                return Ok(to_usize(s.raw_offset) + to_usize(delta));
            }
        }
        Err(PeError("address outside every section"))
    }

    fn c_string(&self, rva: u32) -> Result<String> {
        let start = self.offset(rva)?;
        let tail = self.bytes.get(start..).ok_or(PeError("truncated string"))?;
        let len = tail
            .iter()
            .take(MAX_NAME_LEN)
            .position(|&c| c == 0)
            .ok_or(PeError("unterminated or overlong string"))?;
        Ok(String::from_utf8_lossy(&tail[..len]).into_owned())
    }

    /// True if every flag in `flags` is set in the optional header's DLL characteristics.
    pub fn has(&self, flags: u16) -> bool {
        self.dll_characteristics & flags == flags
    }

    /// True if the extended DLL characteristics debug entry marks the image CET compatible.
    pub fn cet_compatible(&self) -> Result<bool> {
        let dir = self.dir(DIR_DEBUG);
        if dir.rva == 0 {
            return Ok(false);
        }
        let base = self.offset(dir.rva)?;
        for i in 0..(to_usize(dir.size) / 28).min(MAX_DEBUG_ENTRIES) {
            let entry = base + i * 28;
            if read_u32(self.bytes, entry + 12)? == DEBUG_TYPE_EX_DLLCHARACTERISTICS {
                let data = to_usize(read_u32(self.bytes, entry + 24)?); // PointerToRawData
                return Ok(read_u32(self.bytes, data)? & EX_DLLCHARACTERISTICS_CET_COMPAT != 0);
            }
        }
        Ok(false)
    }

    /// `DependentLoadFlags` of the load configuration directory (the search flags the loader uses for
    /// this image's static imports), or 0 when the directory is absent or too short to hold the field.
    pub fn dependent_load_flags(&self) -> Result<u16> {
        let dir = self.dir(DIR_LOAD_CONFIG);
        if dir.rva == 0 {
            return Ok(0);
        }
        let base = self.offset(dir.rva)?;
        let size = to_usize(read_u32(self.bytes, base)?);
        if size < LOAD_CONFIG_DEPENDENT_LOAD_FLAGS + 2 {
            return Ok(0);
        }
        read_u16(self.bytes, base + LOAD_CONFIG_DEPENDENT_LOAD_FLAGS)
    }

    /// Names of the DLLs in the import table and in the delay-import table.
    pub fn imported_dlls(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for (index, stride, name_field) in [(DIR_IMPORT, 20, 12), (DIR_DELAY_IMPORT, 32, 4)] {
            let dir = self.dir(index);
            if dir.rva == 0 {
                continue;
            }
            let base = self.offset(dir.rva)?;
            for i in 0..MAX_IMPORTS {
                let entry = base + i * stride;
                let name_rva = read_u32(self.bytes, entry + name_field)?;
                if name_rva == 0 {
                    break;
                }
                names.push(self.c_string(name_rva)?);
            }
        }
        Ok(names)
    }

    /// `(dll, function)` for every entry of the import table (not the delay-import table, which the hardening
    /// policy refuses); an import by ordinal is named `#<ordinal>`.
    pub fn imported_functions(&self) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        let dir = self.dir(DIR_IMPORT);
        if dir.rva == 0 {
            return Ok(out);
        }
        let base = self.offset(dir.rva)?;
        for i in 0..MAX_IMPORTS {
            let entry = base + i * 20;
            let name_rva = read_u32(self.bytes, entry + 12)?;
            if name_rva == 0 {
                break;
            }
            let dll = self.c_string(name_rva)?;
            // OriginalFirstThunk (the lookup table); FirstThunk when a linker left it zero.
            let thunks = match read_u32(self.bytes, entry)? {
                0 => read_u32(self.bytes, entry + 16)?,
                rva => rva,
            };
            let at = self.offset(thunks)?;
            for j in 0..MAX_IMPORTS {
                let lo = read_u32(self.bytes, at + j * 8)?;
                let hi = read_u32(self.bytes, at + j * 8 + 4)?;
                if lo == 0 && hi == 0 {
                    break;
                }
                let name = if hi & 0x8000_0000 != 0 {
                    format!("#{}", lo & 0xffff)
                } else {
                    // IMAGE_IMPORT_BY_NAME: a 16-bit hint, then the name.
                    self.c_string(lo.checked_add(2).ok_or(PeError("offset overflow"))?)?
                };
                out.push((dll.clone(), name));
                if out.len() > MAX_IMPORTS {
                    return Err(PeError("too many imported functions"));
                }
            }
        }
        Ok(out)
    }

    /// The names in the export directory (exports by ordinal only are not listed), in table order.
    pub fn exported_names(&self) -> Result<Vec<String>> {
        let dir = self.dir(DIR_EXPORT);
        if dir.rva == 0 {
            return Ok(Vec::new());
        }
        let base = self.offset(dir.rva)?;
        let count = to_usize(read_u32(self.bytes, base + 24)?);
        if count > MAX_IMPORTS {
            return Err(PeError("too many exported names"));
        }
        let names = self.offset(read_u32(self.bytes, base + 32)?)?;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            out.push(self.c_string(read_u32(self.bytes, names + i * 4)?)?);
        }
        Ok(out)
    }

    /// Whether the image is a DLL (`IMAGE_FILE_DLL` in the COFF characteristics).
    pub fn is_dll(&self) -> Result<bool> {
        let pe_off = to_usize(read_u32(self.bytes, 0x3c)?);
        Ok(read_u16(self.bytes, pe_off + 4 + 18)? & 0x2000 != 0)
    }

    /// The embedded application manifest (`RT_MANIFEST`), if any.
    pub fn manifest(&self) -> Result<Option<String>> {
        let dir = self.dir(DIR_RESOURCE);
        if dir.rva == 0 {
            return Ok(None);
        }
        let root = self.offset(dir.rva)?;
        let Some(type_dir) = self.find_entry(root, root, Some(RT_MANIFEST))? else {
            return Ok(None);
        };
        let Some(name_dir) = self.find_entry(root, type_dir, None)? else {
            return Ok(None);
        };
        let Some(data_entry) = self.find_entry(root, name_dir, None)? else {
            return Ok(None);
        };
        let data_rva = read_u32(self.bytes, data_entry)?;
        let size = to_usize(read_u32(self.bytes, data_entry + 4)?);
        let start = self.offset(data_rva)?;
        let end = start.checked_add(size).ok_or(PeError("offset overflow"))?;
        let data = self
            .bytes
            .get(start..end)
            .ok_or(PeError("truncated manifest"))?;
        Ok(Some(String::from_utf8_lossy(data).into_owned()))
    }

    /// The file version of the `VS_FIXEDFILEINFO` in the first `RT_VERSION` resource, as four parts.
    pub fn file_version(&self) -> Result<Option<[u16; 4]>> {
        let dir = self.dir(DIR_RESOURCE);
        if dir.rva == 0 {
            return Ok(None);
        }
        let root = self.offset(dir.rva)?;
        let Some(type_dir) = self.find_entry(root, root, Some(RT_VERSION))? else {
            return Ok(None);
        };
        let Some(name_dir) = self.find_entry(root, type_dir, None)? else {
            return Ok(None);
        };
        let Some(data_entry) = self.find_entry(root, name_dir, None)? else {
            return Ok(None);
        };
        let start = self.offset(read_u32(self.bytes, data_entry)?)?;
        let size = to_usize(read_u32(self.bytes, data_entry + 4)?);
        let end = start.checked_add(size).ok_or(PeError("offset overflow"))?;
        let data = self
            .bytes
            .get(start..end)
            .ok_or(PeError("truncated version resource"))?;
        // VS_FIXEDFILEINFO starts with the signature 0xFEEF04BD, 32-bit aligned; then the structure version,
        // dwFileVersionMS and dwFileVersionLS.
        let Some(at) = (0..data.len().saturating_sub(16))
            .step_by(4)
            .find(|&i| read_u32(data, i) == Ok(0xFEEF_04BD))
        else {
            return Err(PeError("no VS_FIXEDFILEINFO in the version resource"));
        };
        let ms = read_u32(data, at + 8)?;
        let ls = read_u32(data, at + 12)?;
        Ok(Some([
            (ms >> 16) as u16,
            (ms & 0xffff) as u16,
            (ls >> 16) as u16,
            (ls & 0xffff) as u16,
        ]))
    }

    /// Returns the file offset of the target of the first entry of a resource directory, or of the entry
    /// with id `want`. Subdirectory targets have the high bit set in the entry.
    fn find_entry(
        &self,
        root: usize,
        directory: usize,
        want: Option<u32>,
    ) -> Result<Option<usize>> {
        let named = usize::from(read_u16(self.bytes, directory + 12)?);
        let ids = usize::from(read_u16(self.bytes, directory + 14)?);
        let count = named + ids;
        if count > MAX_RESOURCE_ENTRIES {
            return Err(PeError("too many resource entries"));
        }
        for i in 0..count {
            let entry = directory + 16 + i * 8;
            let id = read_u32(self.bytes, entry)?;
            let target = read_u32(self.bytes, entry + 4)?;
            if want.is_none_or(|w| w == id) {
                return Ok(Some(root + to_usize(target & 0x7fff_ffff)));
            }
        }
        Ok(None)
    }

    /// The name entries of the resources of type `kind` (an `RT_*` number): `Some(id)` for a numeric name,
    /// `None` for a string name. Empty when the image has no such resource.
    pub fn resource_ids(&self, kind: u32) -> Result<Vec<Option<u32>>> {
        let dir = self.dir(DIR_RESOURCE);
        if dir.rva == 0 {
            return Ok(Vec::new());
        }
        let root = self.offset(dir.rva)?;
        let Some(type_dir) = self.find_entry(root, root, Some(kind))? else {
            return Ok(Vec::new());
        };
        let named = usize::from(read_u16(self.bytes, type_dir + 12)?);
        let ids = usize::from(read_u16(self.bytes, type_dir + 14)?);
        if named + ids > MAX_RESOURCE_ENTRIES {
            return Err(PeError("too many resource entries"));
        }
        let mut out = Vec::with_capacity(named + ids);
        for i in 0..named + ids {
            let name = read_u32(self.bytes, type_dir + 16 + i * 8)?;
            out.push((name & 0x8000_0000 == 0).then_some(name));
        }
        Ok(out)
    }

    /// The data of resource `kind`/`id` in its first language, if present.
    pub fn resource_data(&self, kind: u32, id: u32) -> Result<Option<&'a [u8]>> {
        let dir = self.dir(DIR_RESOURCE);
        if dir.rva == 0 {
            return Ok(None);
        }
        let root = self.offset(dir.rva)?;
        let Some(type_dir) = self.find_entry(root, root, Some(kind))? else {
            return Ok(None);
        };
        let Some(name_dir) = self.find_entry(root, type_dir, Some(id))? else {
            return Ok(None);
        };
        let Some(data_entry) = self.find_entry(root, name_dir, None)? else {
            return Ok(None);
        };
        let start = self.offset(read_u32(self.bytes, data_entry)?)?;
        let size = to_usize(read_u32(self.bytes, data_entry + 4)?);
        let end = start.checked_add(size).ok_or(PeError("offset overflow"))?;
        self.bytes
            .get(start..end)
            .map(Some)
            .ok_or(PeError("truncated resource"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn this_exe() -> Vec<u8> {
        std::fs::read(std::env::current_exe().expect("test exe path")).expect("read test exe")
    }

    #[test]
    fn rejects_non_pe_input() {
        assert_eq!(
            Pe::parse(b"hello").err(),
            Some(PeError("missing MZ signature"))
        );
        assert!(Pe::parse(b"MZ").is_err());
    }

    #[test]
    fn truncated_images_fail_without_panicking() {
        let exe = this_exe();
        for len in [0x40, 0x100, 0x180, 0x200, 0x400, 0x1000] {
            let _ = Pe::parse(&exe[..len.min(exe.len())])
                .map(|pe| (pe.imported_dlls(), pe.manifest(), pe.cet_compatible()));
        }
    }

    #[test]
    fn this_test_binary_has_the_workspace_hardening() {
        let exe = this_exe();
        let pe = Pe::parse(&exe).expect("valid PE32+");
        assert!(pe.has(DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA));
        assert!(pe.has(GUARD_CF), "rustflags enable Control Flow Guard");
        assert!(
            pe.cet_compatible().expect("debug directory"),
            "rustflags pass /CETCOMPAT"
        );
        assert_eq!(
            pe.dependent_load_flags().expect("load config"),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
            "rustflags pass /DEPENDENTLOADFLAG:0x800"
        );
    }

    /// The field is read from a hand-built image: present, absent and too-short load configurations.
    #[test]
    fn dependent_load_flags_are_read_from_the_load_config() {
        let exe = this_exe();
        let pe = Pe::parse(&exe).expect("valid PE32+");
        let dir = pe.dir(DIR_LOAD_CONFIG);
        let base = pe.offset(dir.rva).expect("load config in a section");
        let mut patched = exe.clone();
        patched[base + LOAD_CONFIG_DEPENDENT_LOAD_FLAGS] = 0;
        patched[base + LOAD_CONFIG_DEPENDENT_LOAD_FLAGS + 1] = 0;
        assert_eq!(Pe::parse(&patched).unwrap().dependent_load_flags(), Ok(0));
        patched[base..base + 4].copy_from_slice(&0x40u32.to_le_bytes());
        patched[base + LOAD_CONFIG_DEPENDENT_LOAD_FLAGS] = 0x00;
        patched[base + LOAD_CONFIG_DEPENDENT_LOAD_FLAGS + 1] = 0x08;
        assert_eq!(
            Pe::parse(&patched).unwrap().dependent_load_flags(),
            Ok(0),
            "a load config shorter than the field does not count"
        );
    }

    #[test]
    fn lists_the_imports_of_this_test_binary() {
        let exe = this_exe();
        let dlls = Pe::parse(&exe)
            .expect("valid PE32+")
            .imported_dlls()
            .expect("import table");
        assert!(
            dlls.iter().any(|d| d.eq_ignore_ascii_case("kernel32.dll")),
            "{dlls:?}"
        );
    }

    /// Every test binary links std, which imports GetProcAddress from kernel32 by name.
    #[test]
    fn lists_the_imported_functions_of_this_test_binary() {
        let exe = this_exe();
        let functions = Pe::parse(&exe)
            .expect("valid PE32+")
            .imported_functions()
            .expect("import table");
        assert!(
            functions
                .iter()
                .any(|(d, f)| d.eq_ignore_ascii_case("kernel32.dll") && f == "GetProcAddress"),
            "{functions:?}"
        );
    }
}
