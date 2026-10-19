//! Windows Installer (`msi.dll`): the session of Perfy's custom-action DLL (M3b, architecture.md §7.4) and
//! read-only package databases for the MSI table lint (§7.8).
//!
//! [`Session`] wraps the install handle the engine passes to a custom-action entry point. A deferred custom
//! action reads only `CustomActionData` (and the run mode): [`Session::custom_action_data`] is bounded, and
//! [`Session::log`] writes an information record to the installer log through `MsiProcessMessage` with the
//! text in field 1 and a fixed template, after replacing the formatting characters `[`, `]`, `{` and `}`, so
//! that no text is ever expanded by the engine. MSI handles are integers checked by the engine, so a stale or
//! foreign handle makes a call fail; no pointer is derived from it.
//!
//! [`Database::open_readonly`] opens a package with `MSIDBOPEN_READONLY` (the file is never written) and reads
//! whole tables, typed by the column definitions (`MSICOLINFO_TYPES`), streams included, and the summary
//! information. SQL is built only from table names checked against the MSI identifier grammar.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{wide_until_nul, wide_z};
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLMESSAGE_INFO, MSICOLINFO_NAMES, MSICOLINFO_TYPES, MSIDBOPEN_READONLY, MSIHANDLE,
    MSIRUNMODE, MSIRUNMODE_COMMIT, MSIRUNMODE_ROLLBACK, MSIRUNMODE_SCHEDULED, MsiCloseHandle,
    MsiCreateRecord, MsiDatabaseOpenViewW, MsiGetMode, MsiGetPropertyW, MsiGetSummaryInformationW,
    MsiOpenDatabaseW, MsiProcessMessage, MsiRecordGetFieldCount, MsiRecordGetInteger,
    MsiRecordGetStringW, MsiRecordIsNull, MsiRecordReadStream, MsiRecordSetStringW,
    MsiSummaryInfoGetPropertyW, MsiViewExecute, MsiViewFetch, MsiViewGetColumnInfo,
};

const ERROR_SUCCESS: u32 = 0;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
/// Largest string read from a record or property (a formatted MSI column holds at most 255 characters,
/// `CustomActionData` is capped by the callers far below this).
pub const MAX_STRING_UNITS: usize = 64 << 10;
/// Largest stream read (the custom-action DLL in the Binary table is well below this).
pub const MAX_STREAM_BYTES: usize = 32 << 20;
/// Largest number of rows read from one table.
pub const MAX_ROWS: usize = 100_000;

/// An MSI handle owned by Rust, closed on drop.
struct Handle(MSIHANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: the handle came from a successful msi.dll call and is closed once, here.
            unsafe { MsiCloseHandle(self.0) };
        }
    }
}

fn check(api: &'static str, status: u32) -> Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::win32(api, status))
    }
}

/// Reads a string through an msi.dll getter that follows the `(buffer, *in/out units)` protocol: the
/// units returned exclude the terminating NUL, and `ERROR_MORE_DATA` asks for a larger buffer.
fn read_string(
    api: &'static str,
    max_units: usize,
    mut call: impl FnMut(*mut u16, *mut u32) -> u32,
) -> Result<String> {
    let mut units = 256usize.min(max_units.max(1));
    loop {
        let mut buf = vec![0u16; units.saturating_add(1)];
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let status = call(buf.as_mut_ptr(), &mut len);
        let got = usize::try_from(len).unwrap_or(usize::MAX);
        match status {
            ERROR_SUCCESS => {
                buf.truncate(got.min(buf.len()));
                return Ok(wide_until_nul(&buf));
            }
            ERROR_MORE_DATA if got > units && got <= max_units => units = got,
            ERROR_MORE_DATA => return Err(Error::TooLarge { api, needed: got }),
            other => return Err(Error::win32(api, other)),
        }
    }
}

/// The custom-action run modes Perfy asks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    /// A deferred action running in the script.
    Scheduled,
    /// A rollback action running.
    Rollback,
    /// A commit action running.
    Commit,
}

impl RunMode {
    fn raw(self) -> MSIRUNMODE {
        match self {
            RunMode::Scheduled => MSIRUNMODE_SCHEDULED,
            RunMode::Rollback => MSIRUNMODE_ROLLBACK,
            RunMode::Commit => MSIRUNMODE_COMMIT,
        }
    }
}

/// The install session of a custom-action call (the handle is the engine's; it is never closed here).
#[derive(Debug)]
pub struct Session {
    handle: MSIHANDLE,
}

/// Replaces the characters the installer's record formatting interprets.
pub fn log_safe(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            '{' => '<',
            '}' => '>',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

impl Session {
    /// The session of the install handle passed to a custom-action entry point.
    pub fn new(handle: MSIHANDLE) -> Session {
        Session { handle }
    }

    /// The property `name`, at most `max_units` UTF-16 units (more is an error).
    pub fn property(&self, name: &str, max_units: usize) -> Result<String> {
        let wide = wide_z(name);
        read_string("MsiGetPropertyW", max_units, |buf, len| {
            // SAFETY: `wide` is NUL-terminated; `buf` is writable for `*len` units (the buffer length);
            // both outlive the call.
            unsafe { MsiGetPropertyW(self.handle, wide.as_ptr(), buf, len) }
        })
    }

    /// `CustomActionData`, the only input of a deferred, rollback or commit action.
    pub fn custom_action_data(&self, max_units: usize) -> Result<String> {
        self.property("CustomActionData", max_units)
    }

    /// Whether the engine runs this action in `mode`.
    pub fn mode(&self, mode: RunMode) -> bool {
        // SAFETY: plain call on an integer handle; an invalid handle returns FALSE.
        unsafe { MsiGetMode(self.handle, mode.raw()) != 0 }
    }

    /// Writes `text` (made [`log_safe`], at most 4096 characters) to the installer log as an information
    /// message. Logging never fails the action.
    pub fn log(&self, text: &str) {
        let safe: String = log_safe(text).chars().take(4096).collect();
        // SAFETY: creates a record of one field; the handle is owned below.
        let record = Handle(unsafe { MsiCreateRecord(1) });
        if record.0 == 0 {
            return;
        }
        let template = wide_z("[1]");
        let body = wide_z(&safe);
        // SAFETY: the record is open; the string is NUL-terminated and outlives the call. Field 0 is the
        // template, field 1 the text, which the engine substitutes without formatting it again.
        unsafe { MsiRecordSetStringW(record.0, 0, template.as_ptr()) };
        // SAFETY: as above.
        unsafe { MsiRecordSetStringW(record.0, 1, body.as_ptr()) };
        // SAFETY: plain call with the session and record handles; an invalid session handle is refused.
        unsafe { MsiProcessMessage(self.handle, INSTALLMESSAGE_INFO, record.0) };
    }
}

/// One field of a database row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    Null,
    Int(i32),
    Str(String),
    Stream(Vec<u8>),
}

impl Field {
    /// The text of a string field, `""` for null, the decimal form of an integer, `<stream N bytes>`.
    pub fn text(&self) -> String {
        match self {
            Field::Null => String::new(),
            Field::Int(i) => i.to_string(),
            Field::Str(s) => s.clone(),
            Field::Stream(b) => format!("<stream {} bytes>", b.len()),
        }
    }
}

/// A whole table: column names and types (`s72`, `I2`, `v0`, ...) and its rows in the engine's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<String>,
    pub types: Vec<String>,
    pub rows: Vec<Vec<Field>>,
}

/// One summary-information property.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummaryValue {
    Empty,
    Int(i32),
    Text(String),
    /// A `FILETIME` as 100 ns intervals since 1601.
    Time(u64),
}

/// Whether `name` is an MSI identifier (a letter or underscore, then letters, digits, `_` and `.`), at most
/// 64 characters: the only text ever placed in SQL here.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 64
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// A package database opened read-only.
pub struct Database(Handle);

struct Record(Handle);

impl Record {
    fn count(&self) -> u32 {
        // SAFETY: plain call on an open record handle.
        unsafe { MsiRecordGetFieldCount(self.0.0) }
    }

    fn string(&self, field: u32) -> Result<String> {
        read_string("MsiRecordGetStringW", MAX_STRING_UNITS, |buf, len| {
            // SAFETY: `buf` is writable for `*len` units; the record is open.
            unsafe { MsiRecordGetStringW(self.0.0, field, buf, len) }
        })
    }

    fn is_null(&self, field: u32) -> bool {
        // SAFETY: plain call on an open record handle.
        unsafe { MsiRecordIsNull(self.0.0, field) != 0 }
    }

    fn integer(&self, field: u32) -> i32 {
        // SAFETY: plain call on an open record handle.
        unsafe { MsiRecordGetInteger(self.0.0, field) }
    }

    fn stream(&self, field: u32) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 64 << 10];
        loop {
            let mut len = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            // SAFETY: `chunk` is writable for `len` bytes; the record is open.
            let status =
                unsafe { MsiRecordReadStream(self.0.0, field, chunk.as_mut_ptr(), &mut len) };
            check("MsiRecordReadStream", status)?;
            let got = usize::try_from(len).unwrap_or(usize::MAX).min(chunk.len());
            if got == 0 {
                return Ok(out);
            }
            if out.len().saturating_add(got) > MAX_STREAM_BYTES {
                return Err(Error::TooLarge {
                    api: "MsiRecordReadStream",
                    needed: out.len().saturating_add(got),
                });
            }
            out.extend_from_slice(chunk.get(..got).unwrap_or_default());
        }
    }
}

struct View(Handle);

impl View {
    fn fetch(&self) -> Result<Option<Record>> {
        let mut h: MSIHANDLE = 0;
        // SAFETY: the view is open and executed; `h` is writable.
        let status = unsafe { MsiViewFetch(self.0.0, &mut h) };
        match status {
            ERROR_SUCCESS => Ok(Some(Record(Handle(h)))),
            ERROR_NO_MORE_ITEMS => Ok(None),
            other => Err(Error::win32("MsiViewFetch", other)),
        }
    }

    fn column_info(&self, kind: i32) -> Result<Vec<String>> {
        let mut h: MSIHANDLE = 0;
        // SAFETY: the view is open; `h` is writable.
        check("MsiViewGetColumnInfo", unsafe {
            MsiViewGetColumnInfo(self.0.0, kind, &mut h)
        })?;
        let record = Record(Handle(h));
        (1..=record.count()).map(|i| record.string(i)).collect()
    }
}

impl Database {
    /// Opens the package at `path` read-only (`MSIDBOPEN_READONLY`).
    pub fn open_readonly(path: &str) -> Result<Database> {
        let wide = wide_z(path);
        let mut h: MSIHANDLE = 0;
        // SAFETY: `wide` is NUL-terminated; the persist argument is the predefined read-only mode constant
        // (not a pointer that is dereferenced); `h` is writable.
        check("MsiOpenDatabaseW", unsafe {
            MsiOpenDatabaseW(wide.as_ptr(), MSIDBOPEN_READONLY, &mut h)
        })?;
        Ok(Database(Handle(h)))
    }

    fn view(&self, sql: &str) -> Result<View> {
        let wide = wide_z(sql);
        let mut h: MSIHANDLE = 0;
        // SAFETY: the database is open; `wide` is NUL-terminated; `h` is writable.
        check("MsiDatabaseOpenViewW", unsafe {
            MsiDatabaseOpenViewW(self.0.0, wide.as_ptr(), &mut h)
        })?;
        let view = View(Handle(h));
        // SAFETY: the view is open; no parameter record.
        check("MsiViewExecute", unsafe { MsiViewExecute(view.0.0, 0) })?;
        Ok(view)
    }

    /// The names of every table of the package, sorted.
    pub fn tables(&self) -> Result<Vec<String>> {
        let view = self.view("SELECT `Name` FROM `_Tables`")?;
        let mut out = Vec::new();
        while let Some(record) = view.fetch()? {
            out.push(record.string(1)?);
        }
        out.sort();
        Ok(out)
    }

    /// Every row of `table` (an MSI identifier), typed by its column definitions.
    pub fn table(&self, table: &str) -> Result<Table> {
        if !is_identifier(table) {
            return Err(Error::Malformed {
                api: "MsiDatabaseOpenViewW",
                what: "table name is not an identifier",
            });
        }
        let view = self.view(&format!("SELECT * FROM `{table}`"))?;
        let columns = view.column_info(MSICOLINFO_NAMES)?;
        let types = view.column_info(MSICOLINFO_TYPES)?;
        let mut rows = Vec::new();
        while let Some(record) = view.fetch()? {
            if rows.len() >= MAX_ROWS {
                return Err(Error::TooLarge {
                    api: "MsiViewFetch",
                    needed: rows.len(),
                });
            }
            let mut row = Vec::with_capacity(types.len());
            for (i, kind) in (1u32..).zip(&types) {
                let class = kind.chars().next().unwrap_or('s').to_ascii_lowercase();
                row.push(if class == 'v' {
                    Field::Stream(record.stream(i)?)
                } else if record.is_null(i) {
                    Field::Null
                } else if class == 'i' || class == 'j' {
                    Field::Int(record.integer(i))
                } else {
                    Field::Str(record.string(i)?)
                });
            }
            rows.push(row);
        }
        Ok(Table {
            name: table.to_owned(),
            columns,
            types,
            rows,
        })
    }

    /// The summary-information property `id` (`PID_*`: 7 template, 9 revision number, 14 page count,
    /// 15 word count, 19 security, ...).
    pub fn summary(&self, id: u32) -> Result<SummaryValue> {
        let mut h: MSIHANDLE = 0;
        // SAFETY: the database is open; no path, no update count (read-only); `h` is writable.
        check("MsiGetSummaryInformationW", unsafe {
            MsiGetSummaryInformationW(self.0.0, std::ptr::null(), 0, &mut h)
        })?;
        let info = Handle(h);
        let mut kind = 0u32;
        let mut int = 0i32;
        let mut time = FILETIME::default();
        let text = read_string(
            "MsiSummaryInfoGetPropertyW",
            MAX_STRING_UNITS,
            |buf, len| {
                // SAFETY: every output pointer is writable and outlives the call; `buf` holds `*len` units.
                unsafe {
                    MsiSummaryInfoGetPropertyW(info.0, id, &mut kind, &mut int, &mut time, buf, len)
                }
            },
        )?;
        const VT_EMPTY: u32 = 0;
        const VT_I2: u32 = 2;
        const VT_I4: u32 = 3;
        const VT_LPSTR: u32 = 30;
        const VT_FILETIME: u32 = 64;
        Ok(match kind {
            VT_EMPTY => SummaryValue::Empty,
            VT_I2 | VT_I4 => SummaryValue::Int(int),
            VT_LPSTR => SummaryValue::Text(text),
            VT_FILETIME => SummaryValue::Time(
                (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime),
            ),
            _ => {
                return Err(Error::Malformed {
                    api: "MsiSummaryInfoGetPropertyW",
                    what: "unexpected property type",
                });
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn log_text_cannot_reach_the_record_formatter() {
        assert_eq!(
            log_safe("reader [ProductCode] {x}\r\nok"),
            "reader (ProductCode) <x>  ok"
        );
    }

    #[test]
    fn only_identifiers_reach_sql() {
        for ok in [
            "File",
            "_Tables",
            "MsiLockPermissionsEx",
            "Wix4.Thing",
            "a1_",
        ] {
            assert!(is_identifier(ok), "{ok}");
        }
        for bad in [
            "",
            "1File",
            "File`",
            "File; DROP",
            "a b",
            "Ünï",
            &"a".repeat(65),
        ] {
            assert!(!is_identifier(bad), "{bad}");
        }
    }

    /// Test fixture: a package with a Property table, a Binary table holding a stream and a summary stream,
    /// written through msi.dll in a scratch folder (nothing is installed).
    fn write_package(path: &std::path::Path, stream: &std::path::Path) {
        use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
            MSIDBOPEN_CREATE, MsiDatabaseCommit, MsiRecordSetInteger, MsiRecordSetStreamW,
            MsiSummaryInfoPersist, MsiSummaryInfoSetPropertyW,
        };
        let ok = |status: u32, what: &str| assert_eq!(status, 0, "{what}");
        let wide = wide_z(path.to_str().unwrap());
        let mut h: MSIHANDLE = 0;
        // SAFETY: test fixture; NUL-terminated path, predefined create mode, writable out handle.
        let status = unsafe { MsiOpenDatabaseW(wide.as_ptr(), MSIDBOPEN_CREATE, &mut h) };
        ok(status, "create");
        let db = Database(Handle(h));
        let exec = |sql: &str, record: MSIHANDLE| {
            let q = wide_z(sql);
            let mut v: MSIHANDLE = 0;
            // SAFETY: open database, NUL-terminated query, writable out handle.
            let status = unsafe { MsiDatabaseOpenViewW(db.0.0, q.as_ptr(), &mut v) };
            ok(status, sql);
            let view = Handle(v);
            // SAFETY: open view; `record` is 0 or an open record.
            let status = unsafe { MsiViewExecute(view.0, record) };
            ok(status, sql);
        };
        exec(
            "CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` LONGCHAR NOT NULL PRIMARY KEY `Property`)",
            0,
        );
        exec(
            "CREATE TABLE `Binary` (`Name` CHAR(72) NOT NULL, `Data` OBJECT NOT NULL PRIMARY KEY `Name`)",
            0,
        );
        exec(
            "CREATE TABLE `Numbers` (`Key` CHAR(8) NOT NULL, `N` SHORT PRIMARY KEY `Key`)",
            0,
        );
        exec(
            "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ALLUSERS', '1')",
            0,
        );
        exec(
            "INSERT INTO `Property` (`Property`, `Value`) VALUES ('Text', '[ProductCode] x')",
            0,
        );
        exec("INSERT INTO `Numbers` (`Key`) VALUES ('null')", 0);
        // SAFETY: a record of two fields, owned below.
        let rec = Handle(unsafe { MsiCreateRecord(2) });
        let key = wide_z("one");
        // SAFETY: open record, NUL-terminated value.
        let status = unsafe { MsiRecordSetStringW(rec.0, 1, key.as_ptr()) };
        ok(status, "key");
        // SAFETY: open record.
        let status = unsafe { MsiRecordSetInteger(rec.0, 2, 1603) };
        ok(status, "integer");
        exec("INSERT INTO `Numbers` (`Key`, `N`) VALUES (?, ?)", rec.0);
        // SAFETY: a record of two fields, owned below.
        let rec = Handle(unsafe { MsiCreateRecord(2) });
        let name = wide_z("PerfySetup");
        let file = wide_z(stream.to_str().unwrap());
        // SAFETY: open record, NUL-terminated string.
        let status = unsafe { MsiRecordSetStringW(rec.0, 1, name.as_ptr()) };
        ok(status, "name");
        // SAFETY: open record, NUL-terminated path of an existing file.
        let status = unsafe { MsiRecordSetStreamW(rec.0, 2, file.as_ptr()) };
        ok(status, "stream");
        exec("INSERT INTO `Binary` (`Name`, `Data`) VALUES (?, ?)", rec.0);
        let mut si: MSIHANDLE = 0;
        // SAFETY: open database, update count 4, writable out handle.
        let status = unsafe { MsiGetSummaryInformationW(db.0.0, std::ptr::null(), 4, &mut si) };
        ok(status, "summary");
        let si = Handle(si);
        let template = wide_z("x64;1033");
        let null_time = std::ptr::null_mut();
        // SAFETY: open summary handle; VT_LPSTR with a NUL-terminated value.
        let status =
            unsafe { MsiSummaryInfoSetPropertyW(si.0, 7, 30, 0, null_time, template.as_ptr()) };
        ok(status, "template");
        for (id, value) in [(15u32, 2i32), (19, 2)] {
            // SAFETY: open summary handle; VT_I4 value, no string.
            let status = unsafe {
                MsiSummaryInfoSetPropertyW(si.0, id, 3, value, null_time, std::ptr::null())
            };
            ok(status, "integer property");
        }
        // SAFETY: open summary handle.
        let status = unsafe { MsiSummaryInfoPersist(si.0) };
        ok(status, "persist");
        drop(si);
        // SAFETY: open database.
        let status = unsafe { MsiDatabaseCommit(db.0.0) };
        ok(status, "commit");
    }

    /// Strings (never formatted), integers, nulls, streams and summary properties read back exactly, and the
    /// read-only open leaves the file unchanged.
    #[test]
    fn os_a_package_reads_back_typed_and_unchanged() {
        let dir = std::env::temp_dir().join(format!(
            "perfy-msi-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let blob: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let stream = dir.join("blob.bin");
        std::fs::write(&stream, &blob).unwrap();
        let path = dir.join("fixture.msi");
        write_package(&path, &stream);
        let before = std::fs::read(&path).unwrap();
        {
            let db = Database::open_readonly(path.to_str().unwrap()).unwrap();
            let tables = db.tables().unwrap();
            for t in ["Binary", "Numbers", "Property"] {
                assert!(tables.iter().any(|n| n == t), "{tables:?}");
            }
            let property = db.table("Property").unwrap();
            assert_eq!(property.columns, ["Property", "Value"]);
            let text = property
                .rows
                .iter()
                .find(|r| r[0] == Field::Str("Text".into()))
                .unwrap();
            assert_eq!(text[1], Field::Str("[ProductCode] x".into()));
            let numbers = db.table("Numbers").unwrap();
            assert!(numbers.types[1].starts_with('I'), "{:?}", numbers.types);
            assert!(
                numbers
                    .rows
                    .contains(&vec![Field::Str("one".into()), Field::Int(1603)])
            );
            assert!(
                numbers
                    .rows
                    .contains(&vec![Field::Str("null".into()), Field::Null])
            );
            let binary = db.table("Binary").unwrap();
            assert_eq!(binary.rows[0][1], Field::Stream(blob));
            assert_eq!(
                db.summary(7).unwrap(),
                SummaryValue::Text("x64;1033".into())
            );
            assert_eq!(db.summary(15).unwrap(), SummaryValue::Int(2));
            assert_eq!(db.summary(19).unwrap(), SummaryValue::Int(2));
            assert!(db.table("No`Such").is_err());
            assert!(db.table("Absent").is_err());
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn os_a_missing_package_does_not_open() {
        let path =
            std::env::temp_dir().join(format!("perfy-msi-missing-{}.msi", std::process::id()));
        assert!(Database::open_readonly(path.to_str().unwrap()).is_err());
    }

    /// A session on a handle the engine never issued answers like an invalid handle: no property, no mode.
    #[test]
    fn os_a_foreign_handle_reads_nothing() {
        let session = Session::new(0x7fff_0001);
        assert!(session.custom_action_data(1024).is_err());
        assert!(!session.mode(RunMode::Rollback));
        session.log("no effect");
    }
}
