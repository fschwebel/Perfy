//! The versions of the vendor files in the hardware report (DEC-248 HRS-8): PawnIO's library and utility, the SHA-256
//! of the PawnIO modules Perfy ships, the Ryzen Master SDK's DLLs and driver, and PresentMon. They are read as the
//! signed-in user from the files' bytes, without loading, starting or opening anything of them: the bytes are read
//! with a bound ([`MAX_FILE`]) and the file version resource is parsed from them (`perfy_win::pe::file_version`), as
//! the AMD runtimes' versions are (`ui::local::runtime_version_at`).
//!
//! The folders are the ones Perfy's setup stored: `PawnioDir` and `RmsdkDir` of `HKLM\SOFTWARE\Perfy` (read as the
//! user: the key's other values, the reader SID among them, are never read), and Perfy's install folder. Nothing is
//! printed but file names that Perfy itself names or that match a fixed shape, version numbers, and the first 12
//! digits of a hash; the reason that a file was not read is escaped by the report like any other text.
//!
//! Each file may be absent, unreadable, too large, not a PE image or hold no version resource: each gives its own
//! words and leaves the other files and the rest of the report alone.

use std::io::Read;
use std::path::Path;

/// The key of Perfy's setup values.
pub const SETTINGS_KEY: &str = r"SOFTWARE\Perfy";
/// The values holding the PawnIO and the Ryzen Master SDK folders.
pub const PAWNIO_DIR_VALUE: &str = "PawnioDir";
pub const RMSDK_DIR_VALUE: &str = "RmsdkDir";
/// PawnIO's files that carry a version (PawnIO 2.2.0: the library and the utility).
pub const PAWNIO_FILES: [&str; 2] = ["PawnIOLib.dll", "PawnIOUtil.exe"];
/// The Ryzen Master SDK's files that carry a version: the two DLLs and the driver the broker's pins name.
pub const RMSDK_FILES: [&str; 3] = ["Device.dll", "Platform.dll", "AMDRyzenMasterDriver.sys"];
/// The folder of the PawnIO modules, in Perfy's install folder.
pub const MODULES_FOLDER: &str = "pawnio";
/// Largest file read, bytes: the files are under 1 MB; a larger one is not read.
pub const MAX_FILE: u64 = 16 * 1024 * 1024;
/// Most files listed of one folder.
pub const MAX_LISTED: usize = 16;
/// Hex digits of a module's SHA-256 that are written.
pub const HASH_DIGITS: usize = 12;

/// What was found for one part: a sentence, or a list of (file, what was read of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// The part is not set up here: why.
    NotConfigured(String),
    /// Each file with its version, its hash digits, or why it has none.
    Files(Vec<(String, String)>),
    /// The folder could not be read: why.
    NotRead(String),
}

/// The vendor files of the report, in the order it lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorFiles {
    pub pawnio: State,
    pub modules: State,
    pub rmsdk: State,
    pub presentmon: State,
}

/// Whether `dir` is a folder name that the report follows: a drive letter, a backslash, no control character, no `..`
/// part, at most 260 characters. The setup stores such names only; anything else is not followed.
pub fn folder_ok(dir: &str) -> bool {
    let b = dir.as_bytes();
    dir.chars().count() <= 260
        && b.len() >= 3
        && b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.get(1) == Some(&b':')
        && b.get(2) == Some(&b'\\')
        && !dir.chars().any(char::is_control)
        && !dir.contains('/')
        && !dir.split('\\').any(|part| part == ".." || part == ".")
}

/// The bytes of the file at `path`, at most [`MAX_FILE`]: `Ok(None)` when it does not exist, an error for anything
/// else (a folder, a refused open, a larger file).
fn read_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".to_owned());
    }
    if meta.len() > MAX_FILE {
        return Err("larger than 16 MiB".to_owned());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("larger than 16 MiB".to_owned());
    }
    Ok(Some(bytes))
}

/// What the report says of the version of the file `name` in `dir`.
fn version_text(dir: &Path, name: &str) -> String {
    match read_file(&dir.join(name)) {
        Ok(None) => "not found".to_owned(),
        Ok(Some(bytes)) => perfy_win::pe::file_version(&bytes)
            .map_or_else(|| "no version resource".to_owned(), |v| v.to_string()),
        Err(why) => format!("not read: {why}"),
    }
}

/// The versions of `files` in `dir`, one entry each.
fn versions_in(dir: &Path, files: &[&str]) -> State {
    State::Files(
        files
            .iter()
            .map(|f| ((*f).to_owned(), version_text(dir, f)))
            .collect(),
    )
}

/// A file name the report may print from a folder listing: ASCII letters, digits, `.`, `_` and `-`, at most 64.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The names in `dir` that `wanted` accepts and [`safe_name`] allows, sorted, at most [`MAX_LISTED`]; the count of
/// the others of the shape that did not fit. An error for a folder that is absent or unreadable.
fn listing(dir: &Path, wanted: impl Fn(&str) -> bool) -> Result<(Vec<String>, usize), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| safe_name(n) && wanted(n))
        .collect();
    names.sort();
    let more = names.len().saturating_sub(MAX_LISTED);
    names.truncate(MAX_LISTED);
    Ok((names, more))
}

/// PawnIO: the versions of its files in the folder `dir` that setup stored (`Ok(None)`: no value).
pub fn pawnio(dir: Result<Option<String>, String>) -> State {
    folder_versions(dir, PAWNIO_DIR_VALUE, &PAWNIO_FILES)
}

/// The Ryzen Master SDK: the versions of its files in the folder `dir` that setup stored.
pub fn rmsdk(dir: Result<Option<String>, String>) -> State {
    folder_versions(dir, RMSDK_DIR_VALUE, &RMSDK_FILES)
}

fn folder_versions(dir: Result<Option<String>, String>, value: &str, files: &[&str]) -> State {
    match dir {
        Err(why) => State::NotRead(format!("{value} was not read: {why}")),
        Ok(None) => State::NotConfigured(format!("no {value} value in Perfy's settings")),
        Ok(Some(dir)) if !folder_ok(&dir) => {
            State::NotRead(format!("the {value} value is not a folder name"))
        }
        Ok(Some(dir)) => versions_in(Path::new(&dir), files),
    }
}

/// The PawnIO modules in `folder` (`<install>\pawnio`): each `.bin` file with the first [`HASH_DIGITS`] digits of its
/// SHA-256.
pub fn modules_in(folder: &Path) -> State {
    let (names, more) = match listing(folder, |n| n.ends_with(".bin")) {
        Ok(found) => found,
        Err(why) if folder.exists() => return State::NotRead(why),
        Err(_) => {
            return State::NotConfigured("no pawnio folder in Perfy's install folder".to_owned());
        }
    };
    let mut files: Vec<(String, String)> = names
        .into_iter()
        .map(|name| {
            let text = match read_file(&folder.join(&name)) {
                Ok(None) => "not found".to_owned(),
                Ok(Some(bytes)) => {
                    let hex = perfy_win::sha256::hex(&perfy_win::sha256::sha256(&bytes));
                    hex.chars()
                        .take(HASH_DIGITS)
                        .collect::<String>()
                        .to_ascii_lowercase()
                }
                Err(why) => format!("not read: {why}"),
            };
            (name, text)
        })
        .collect();
    if more > 0 {
        files.push((format!("{more} more"), "not listed".to_owned()));
    }
    State::Files(files)
}

/// PresentMon: the executables `PresentMon-*.exe` of the install folder `install` with their versions.
pub fn presentmon_in(install: &Path) -> State {
    let wanted = |n: &str| n.starts_with("PresentMon-") && n.ends_with(".exe");
    match listing(install, wanted) {
        Err(why) => State::NotRead(why),
        Ok((names, _)) if names.is_empty() => {
            State::NotConfigured("no PresentMon file in Perfy's install folder".to_owned())
        }
        Ok((names, _)) => State::Files(
            names
                .into_iter()
                .map(|n| {
                    let text = version_text(install, &n);
                    (n, text)
                })
                .collect(),
        ),
    }
}

/// A string value of Perfy's settings key, read as the user: `Ok(None)` when the value does not exist.
fn setting(value: &str) -> Result<Option<String>, String> {
    perfy_win::reg::hklm_strings(SETTINGS_KEY, value)
        .map(|v| v.and_then(|v| v.into_iter().next()))
        .map_err(|e| e.to_string())
}

/// Reads the files of this computer: the folders of Perfy's settings and its install folder.
pub fn read() -> VendorFiles {
    let install = Path::new(crate::ui::local::INSTALL_DIR);
    VendorFiles {
        pawnio: pawnio(setting(PAWNIO_DIR_VALUE)),
        modules: modules_in(&install.join(MODULES_FOLDER)),
        rmsdk: rmsdk(setting(RMSDK_DIR_VALUE)),
        presentmon: presentmon_in(install),
    }
}

/// The report's lines after the dash: one per part.
pub fn lines(files: &VendorFiles) -> Vec<String> {
    let part = |title: &str, state: &State| match state {
        State::NotConfigured(why) => format!("{title}: not set up ({why})"),
        State::NotRead(why) => format!("{title}: not read ({why})"),
        State::Files(files) if files.is_empty() => format!("{title}: no file found"),
        State::Files(files) => {
            let each: Vec<String> = files.iter().map(|(n, d)| format!("{n} {d}")).collect();
            format!("{title}: {}", each.join(", "))
        }
    };
    vec![
        part("PawnIO", &files.pawnio),
        part(
            "PawnIO modules (file, first 12 digits of the SHA-256)",
            &files.modules,
        ),
        part("Ryzen Master SDK", &files.rmsdk),
        part("PresentMon", &files.presentmon),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "perfy-test-hwfiles-{name}-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&p).expect("temp folder");
        p
    }

    /// A minimal PE image with a version resource: the headers and one `.rsrc` section holding an `RT_VERSION`
    /// resource whose `VS_FIXEDFILEINFO` says `a.b.c.d`.
    fn pe_with_version(v: [u16; 4]) -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        let put16 =
            |b: &mut Vec<u8>, at: usize, v: u16| b[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let put32 =
            |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        b[0] = b'M';
        b[1] = b'Z';
        put32(&mut b, 0x3C, 0x80);
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        // COFF header: x64, one section, optional header of 0xF0 bytes.
        put16(&mut b, 0x84, 0x8664);
        put16(&mut b, 0x86, 1);
        put16(&mut b, 0x94, 0xF0);
        // Optional header: PE32+, 16 data directories.
        put16(&mut b, 0x98, 0x20B);
        put32(&mut b, 0x98 + 108, 16);
        // The resource directory: RVA 0x1000, size 0x100.
        put32(&mut b, 0x98 + 112 + 2 * 8, 0x1000);
        put32(&mut b, 0x98 + 112 + 2 * 8 + 4, 0x100);
        // The section table follows the optional header: .rsrc at RVA 0x1000, raw 0x200, size 0x200.
        let s = 0x98 + 0xF0;
        b[s..s + 5].copy_from_slice(b".rsrc");
        put32(&mut b, s + 8, 0x200);
        put32(&mut b, s + 12, 0x1000);
        put32(&mut b, s + 16, 0x200);
        put32(&mut b, s + 20, 0x200);
        // Resource tree at 0x200: type RT_VERSION (16) -> name 1 -> language 0x409 -> data entry.
        let r = 0x200;
        put16(&mut b, r + 14, 1);
        put32(&mut b, r + 16, 16);
        put32(&mut b, r + 20, 0x8000_0000 | 0x18);
        put16(&mut b, r + 0x18 + 14, 1);
        put32(&mut b, r + 0x18 + 16, 1);
        put32(&mut b, r + 0x18 + 20, 0x8000_0000 | 0x30);
        put16(&mut b, r + 0x30 + 14, 1);
        put32(&mut b, r + 0x30 + 16, 0x409);
        put32(&mut b, r + 0x30 + 20, 0x48);
        // The data entry: RVA 0x1060, size 0x5C.
        put32(&mut b, r + 0x48, 0x1060);
        put32(&mut b, r + 0x48 + 4, 0x5C);
        // VS_VERSION_INFO at 0x260: length, value length 0x34, type 0, the key "VS_VERSION_INFO", then the fixed
        // file info at the 4-byte boundary after it.
        let d = r + 0x60;
        put16(&mut b, d, 0x5C);
        put16(&mut b, d + 2, 0x34);
        for (i, u) in "VS_VERSION_INFO".encode_utf16().enumerate() {
            put16(&mut b, d + 6 + 2 * i, u);
        }
        let info = d + 40;
        put32(&mut b, info, 0xFEEF_04BD);
        put32(&mut b, info + 4, 0x0001_0000);
        put32(&mut b, info + 8, (u32::from(v[0]) << 16) | u32::from(v[1]));
        put32(&mut b, info + 12, (u32::from(v[2]) << 16) | u32::from(v[3]));
        b
    }

    #[test]
    fn a_pe_fixture_reads_its_version() {
        let bytes = pe_with_version([2, 2, 0, 7]);
        assert_eq!(
            perfy_win::pe::file_version(&bytes).map(|v| v.to_string()),
            Some("2.2.0.7".to_owned()),
            "the fixture builder must give a readable image"
        );
    }

    #[test]
    fn versions_are_read_from_files_and_each_failure_has_its_words() {
        let d = dir("versions");
        std::fs::write(d.join("PawnIOLib.dll"), pe_with_version([2, 2, 0, 0])).expect("write");
        // Garbage that is not a PE image, and a folder where a file is expected.
        std::fs::write(d.join("PawnIOUtil.exe"), b"MZ garbage").expect("write");
        let state = versions_in(&d, &["PawnIOLib.dll", "PawnIOUtil.exe", "missing.dll"]);
        assert_eq!(
            state,
            State::Files(vec![
                ("PawnIOLib.dll".into(), "2.2.0.0".into()),
                ("PawnIOUtil.exe".into(), "no version resource".into()),
                ("missing.dll".into(), "not found".into()),
            ])
        );
        std::fs::create_dir(d.join("Device.dll")).expect("dir");
        let state = versions_in(&d, &["Device.dll"]);
        let State::Files(files) = state else {
            panic!("files");
        };
        assert!(files[0].1.starts_with("not read: "), "{files:?}");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_file_larger_than_the_bound_is_not_read() {
        let d = dir("large");
        let file = std::fs::File::create(d.join("big.dll")).expect("create");
        file.set_len(MAX_FILE + 1).expect("sparse length");
        drop(file);
        assert_eq!(version_text(&d, "big.dll"), "not read: larger than 16 MiB");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn the_stored_folders_are_checked_before_they_are_followed() {
        assert!(folder_ok(r"C:\Program Files\PawnIO"));
        for bad in [
            "",
            "C:",
            r"\\server\share",
            r"\\?\C:\x",
            r"C:\x\..\y",
            r"C:\.\x",
            "C:/x",
            "relative\\x",
            "C:\\x\0y",
            "C:\\x\ny",
            &format!("C:\\{}", "a".repeat(300)),
        ] {
            assert!(!folder_ok(bad), "{bad:?}");
        }
        // A value that is not followed says so; a missing value says that nothing is set up; an error says why.
        assert!(matches!(pawnio(Ok(Some("..".into()))), State::NotRead(_)));
        assert!(matches!(pawnio(Ok(None)), State::NotConfigured(_)));
        assert!(matches!(rmsdk(Err("denied".into())), State::NotRead(w) if w.contains("denied")));
        // A folder that does not exist: every file is not found.
        let State::Files(files) = rmsdk(Ok(Some(r"Z:\perfy-test-no-such-folder".into()))) else {
            panic!("files");
        };
        assert_eq!(files.len(), RMSDK_FILES.len());
        assert!(files.iter().all(|(_, d)| d == "not found"), "{files:?}");
    }

    #[test]
    fn modules_are_listed_with_twelve_hash_digits_and_nothing_else() {
        let d = dir("modules");
        std::fs::write(d.join("LpcIO.bin"), b"abc").expect("write");
        std::fs::write(d.join("AMDFamily17.bin"), b"").expect("write");
        std::fs::write(d.join("COPYING"), b"licence").expect("write");
        std::fs::write(d.join("jdoe's notes.bin"), b"x").expect("write");
        std::fs::write(d.join("owner@example.org.bin"), b"x").expect("write");
        let State::Files(files) = modules_in(&d) else {
            panic!("files");
        };
        assert_eq!(
            files,
            vec![
                ("AMDFamily17.bin".to_owned(), "e3b0c44298fc".to_owned()),
                ("LpcIO.bin".to_owned(), "ba7816bf8f01".to_owned()),
            ]
        );
        std::fs::remove_dir_all(&d).ok();
        // No folder: not set up. A file in place of the folder: not read.
        let d = dir("modules-missing");
        assert!(matches!(
            modules_in(&d.join("pawnio")),
            State::NotConfigured(_)
        ));
        std::fs::write(d.join("pawnio"), b"x").expect("write");
        assert!(matches!(modules_in(&d.join("pawnio")), State::NotRead(_)));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn more_than_the_most_listed_modules_are_counted() {
        let d = dir("many");
        for i in 0..MAX_LISTED + 3 {
            std::fs::write(d.join(format!("m{i:02}.bin")), b"x").expect("write");
        }
        let State::Files(files) = modules_in(&d) else {
            panic!("files");
        };
        assert_eq!(files.len(), MAX_LISTED + 1);
        assert_eq!(files.last().map(|f| f.0.as_str()), Some("3 more"));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn presentmon_is_found_by_its_file_name_and_read_by_its_bytes() {
        let d = dir("presentmon");
        std::fs::write(
            d.join("PresentMon-2.6.0-x64.exe"),
            pe_with_version([2, 6, 0, 1]),
        )
        .expect("write");
        std::fs::write(d.join("PresentMon-LICENSE.txt"), b"licence").expect("write");
        std::fs::write(d.join("perfy.exe"), b"MZ").expect("write");
        assert_eq!(
            presentmon_in(&d),
            State::Files(vec![("PresentMon-2.6.0-x64.exe".into(), "2.6.0.1".into())])
        );
        std::fs::write(d.join("PresentMon-next.exe"), b"not an image").expect("write");
        let State::Files(files) = presentmon_in(&d) else {
            panic!("files");
        };
        assert_eq!(
            files[1],
            ("PresentMon-next.exe".into(), "no version resource".into())
        );
        std::fs::remove_dir_all(&d).ok();
        let empty = dir("presentmon-none");
        assert!(matches!(presentmon_in(&empty), State::NotConfigured(_)));
        assert!(matches!(
            presentmon_in(&empty.join("absent")),
            State::NotRead(_)
        ));
        std::fs::remove_dir_all(&empty).ok();
    }

    #[test]
    fn the_lines_carry_only_what_was_read() {
        let files = VendorFiles {
            pawnio: State::Files(vec![("PawnIOLib.dll".into(), "2.2.0".into())]),
            modules: State::NotConfigured("no pawnio folder".into()),
            rmsdk: State::NotRead("denied".into()),
            presentmon: State::Files(Vec::new()),
        };
        assert_eq!(
            lines(&files),
            [
                "PawnIO: PawnIOLib.dll 2.2.0",
                "PawnIO modules (file, first 12 digits of the SHA-256): not set up (no pawnio folder)",
                "Ryzen Master SDK: not read (denied)",
                "PresentMon: no file found",
            ]
        );
    }

    /// This computer: reading never panics, whatever is installed, and each part answers.
    #[test]
    fn os_reading_this_computer_answers_each_part() {
        let files = read();
        assert_eq!(lines(&files).len(), 4);
    }
}
