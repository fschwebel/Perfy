//! Repository privacy checks.
//!
//! `leakcheck` fails if an identifier of this machine or of its user appears in a file of the git index
//! (what a commit contains); `scrub` replaces those identifiers in fixture files with same-length
//! placeholders. Identifiers are read at run time with narrowly targeted queries, kept in memory only and
//! never printed: messages name the category, never the value.
//!
//! Matching: case-insensitive in ASCII and UTF-16LE text; identifiers shorter than [`TOKEN_LEN`] characters
//! match only as whole tokens (no ASCII letter or digit right before or after), so that a short computer
//! name is checked without flagging every word that contains it. Variants: MAC address spellings, UUIDs
//! with and without hyphens and braces, volume serial numbers with the usual hyphen, percent-escaped forms
//! (entity keys) and the raw bytes of hexadecimal serial numbers.

use crate::powershell::encoded_command;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One identifier: what it is, and its value (never printed).
#[derive(Clone)]
pub struct Identifier {
    pub category: String,
    pub value: String,
}

/// Every category the query reads. A query that fails is reported, never skipped silently; a category
/// that simply has no value on this machine (an absent git setting, a virtual adapter) is not an error.
pub const CATEGORIES: &[&str] = &[
    "user name",
    "profile folder name",
    "computer name",
    "user SID",
    "machine SID",
    "machine GUID",
    "system UUID",
    "system serial number",
    "board serial number",
    "BIOS serial number",
    "memory serial number",
    "disk serial number",
    "volume serial number",
    "MAC address",
    "network interface GUID",
    "git e-mail",
    "git user name",
];

/// Emits `category<TAB>value` lines, and `!<TAB>category` for a query that failed.
const QUERY: &str = r#"
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
function Emit([string]$Category, [scriptblock]$Query) {
    try {
        foreach ($v in @(& $Query)) {
            if ($null -ne $v -and ([string]$v).Trim()) { Write-Output ("{0}`t{1}" -f $Category, ([string]$v).Trim()) }
        }
    } catch {
        Write-Output ("!`t{0}" -f $Category)
    }
}
$adapters = { Get-CimInstance Win32_NetworkAdapter -Filter 'PhysicalAdapter=True' }
Emit 'user name' { $env:USERNAME }
Emit 'profile folder name' { Split-Path -Leaf $env:USERPROFILE }
Emit 'computer name' { $env:COMPUTERNAME }
Emit 'user SID' { [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value }
Emit 'machine SID' { [System.Security.Principal.WindowsIdentity]::GetCurrent().User.AccountDomainSid.Value }
Emit 'machine GUID' { (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Cryptography' -Name MachineGuid).MachineGuid }
Emit 'system UUID' { (Get-CimInstance Win32_ComputerSystemProduct).UUID }
Emit 'system serial number' { (Get-CimInstance Win32_ComputerSystemProduct).IdentifyingNumber }
Emit 'board serial number' { (Get-CimInstance Win32_BaseBoard).SerialNumber }
Emit 'BIOS serial number' { (Get-CimInstance Win32_BIOS).SerialNumber }
Emit 'memory serial number' { (Get-CimInstance Win32_PhysicalMemory).SerialNumber }
Emit 'disk serial number' { (Get-CimInstance Win32_DiskDrive).SerialNumber }
Emit 'volume serial number' { (Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3').VolumeSerialNumber }
Emit 'MAC address' { (& $adapters).MACAddress }
Emit 'network interface GUID' { (& $adapters).GUID }
Emit 'git e-mail' { git config user.email; git config --global user.email }
Emit 'git user name' { git config user.name; git config --global user.name }
"#;

/// Values that are generic placeholders rather than identifiers.
const GENERIC: &[&str] = &[
    "to be filled by o.e.m.",
    "default string",
    "system serial number",
    "not applicable",
    "not specified",
    "unknown",
    "none",
    "n/a",
    "03000200-0400-0500-0006-000700080009",
];

/// Shortest value that is checked at all.
const MIN_LEN: usize = 3;
/// Values shorter than this match only as whole tokens.
pub const TOKEN_LEN: usize = 6;

/// Keeps only values that identify something (long enough, not a placeholder, not one repeated char).
pub fn meaningful(value: &str) -> bool {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    let mut chars = lower.chars().filter(|c| c.is_ascii_alphanumeric());
    let first = chars.next();
    v.len() >= MIN_LEN
        && !GENERIC.contains(&lower.as_str())
        && first.is_some_and(|f| chars.any(|c| c != f))
}

/// The identifiers in the query output, and the categories whose query failed.
pub fn parse_identifiers(output: &str) -> (Vec<Identifier>, Vec<String>) {
    let mut ids = Vec::new();
    let mut failed = Vec::new();
    for line in output.lines() {
        let Some((category, value)) = line.split_once('\t') else {
            continue;
        };
        if category == "!" {
            failed.push(value.trim().to_owned());
        } else if meaningful(value) {
            ids.push(Identifier {
                category: category.to_owned(),
                value: value.trim().to_owned(),
            });
        }
    }
    (ids, failed)
}

pub fn read_identifiers() -> Result<Vec<Identifier>, String> {
    let out = Command::new("pwsh.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
        ])
        .arg("-EncodedCommand")
        .arg(encoded_command(QUERY))
        .output()
        .map_err(|e| format!("cannot run pwsh: {e}"))?;
    if !out.status.success() {
        return Err("the identifier query failed".to_owned());
    }
    let (ids, failed) = parse_identifiers(&String::from_utf8_lossy(&out.stdout));
    if let Some(odd) = ids
        .iter()
        .map(|i| i.category.as_str())
        .chain(failed.iter().map(String::as_str))
        .find(|c| !CATEGORIES.contains(c))
    {
        return Err(format!(
            "the identifier query returned an unknown category {odd:?}"
        ));
    }
    if !failed.is_empty() {
        return Err(format!(
            "these identifiers could not be read, so they cannot be checked: {}",
            failed.join(", ")
        ));
    }
    if ids.is_empty() {
        return Err("no machine identifiers could be read".to_owned());
    }
    Ok(ids)
}

/// One byte pattern derived from an identifier.
struct Pattern<'a> {
    category: &'a str,
    needle: Vec<u8>,
    /// Text form matched against the ASCII-lowercased content; raw byte forms are matched as-is.
    folded: bool,
    /// UTF-16LE text (two bytes per character).
    wide: bool,
    /// Short identifier: matches only as a whole token.
    token: bool,
}

impl Pattern<'_> {
    /// Code-unit width for the token-boundary check (0: no check).
    fn token_unit(&self) -> usize {
        match (self.token, self.wide) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        }
    }
}

fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// The percent-escaped form used by entity keys (letters, digits and `._-:&{}\` stay verbatim).
fn percent_escaped(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"._-:&{}\\".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hex_bytes(value: &str) -> Option<Vec<u8>> {
    if value.len() < 8
        || !value.len().is_multiple_of(2)
        || !value.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).ok())
        .collect()
}

/// Text spellings of one identifier (before case folding).
fn spellings(id: &Identifier) -> Vec<String> {
    let v = id.value.as_str();
    let mut out = vec![v.to_owned()];
    match id.category.as_str() {
        "MAC address" => {
            out = [":", "-", ""]
                .iter()
                .map(|sep| v.replace([':', '-'], sep))
                .collect();
        }
        "machine GUID" | "system UUID" | "network interface GUID" => {
            let bare = v.trim_matches(['{', '}']);
            out.push(bare.to_owned());
            out.push(bare.replace('-', ""));
        }
        "volume serial number" if v.len() == 8 => out.push(format!("{}-{}", &v[..4], &v[4..])),
        _ => {}
    }
    let escaped: Vec<String> = out
        .iter()
        .map(|s| percent_escaped(s))
        .filter(|e| !out.contains(e))
        .collect();
    out.extend(escaped);
    out.sort();
    out.dedup();
    out
}

fn patterns(ids: &[Identifier]) -> Vec<Pattern<'_>> {
    let mut out = Vec::new();
    for id in ids {
        for text in spellings(id) {
            let lower = text.to_ascii_lowercase();
            let token = lower.len() < TOKEN_LEN;
            out.push(Pattern {
                category: &id.category,
                needle: utf16le(&lower),
                folded: true,
                wide: true,
                token,
            });
            out.push(Pattern {
                category: &id.category,
                needle: lower.into_bytes(),
                folded: true,
                wide: false,
                token,
            });
        }
        if id.category.ends_with("serial number")
            && let Some(mut raw) = hex_bytes(&id.value)
        {
            if id.category == "volume serial number" {
                raw.reverse(); // stored little-endian in volume boot records
            }
            out.push(Pattern {
                category: &id.category,
                needle: raw,
                folded: false,
                wide: false,
                token: false,
            });
        }
    }
    out
}

/// Whether the code unit of `width` bytes at `at` is an ASCII letter or digit.
fn alnum_unit(content: &[u8], at: usize, width: usize) -> bool {
    match width {
        1 => content.get(at).is_some_and(u8::is_ascii_alphanumeric),
        _ => {
            content.get(at).is_some_and(u8::is_ascii_alphanumeric)
                && content.get(at + 1) == Some(&0)
        }
    }
}

/// Offsets where `p` matches in `haystack`, honouring the token boundaries.
fn matches(haystack: &[u8], p: &Pattern<'_>) -> Vec<usize> {
    let n = p.needle.len();
    if n == 0 || n > haystack.len() {
        return Vec::new();
    }
    (0..=haystack.len() - n)
        .filter(|&at| haystack[at..at + n] == p.needle[..])
        .filter(|&at| {
            let w = p.token_unit();
            w == 0
                || ((at < w || !alnum_unit(haystack, at - w, w))
                    && !alnum_unit(haystack, at + n, w))
        })
        .collect()
}

/// Categories of the identifiers found in `content`.
pub fn found_in(content: &[u8], ids: &[Identifier]) -> Vec<String> {
    let folded = content.to_ascii_lowercase();
    let mut found: Vec<String> = Vec::new();
    for p in patterns(ids) {
        let haystack = if p.folded { &folded } else { content };
        if !matches(haystack, &p).is_empty() && !found.iter().any(|c| c == p.category) {
            found.push(p.category.to_owned());
        }
    }
    found
}

/// Replaces every occurrence of the identifiers with same-length placeholders; returns the count.
pub fn scrub_bytes(content: &mut [u8], ids: &[Identifier]) -> usize {
    let mut count = 0;
    for p in patterns(ids) {
        let haystack = if p.folded {
            content.to_ascii_lowercase()
        } else {
            content.to_vec()
        };
        for at in matches(&haystack, &p) {
            let span = &mut content[at..at + p.needle.len()];
            if p.wide {
                for pair in span.chunks_mut(2) {
                    pair.copy_from_slice(&[b'X', 0]);
                }
            } else {
                span.fill(b'X');
            }
            count += 1;
        }
    }
    count
}

/// Leak check over the files of the git index; returns the problems (never the identifier values).
pub fn leakcheck(repo: &std::path::Path) -> Vec<String> {
    let ids = match read_identifiers() {
        Ok(ids) => ids,
        Err(e) => return vec![e],
    };
    let files = match crate::index::files(repo) {
        Ok(f) => f,
        Err(e) => return vec![e],
    };
    files
        .iter()
        .filter_map(|f| {
            let found = found_in(&f.content, &ids);
            (!found.is_empty()).then(|| format!("{} contains: {}", f.path, found.join(", ")))
        })
        .collect()
}

/// What [`check_artefacts`] read: files on disk, streams of compound files, cabinets expanded and their files.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Checked {
    pub files: usize,
    pub streams: usize,
    pub cabinets: usize,
    pub cabinet_files: usize,
}

/// `FILE_ATTRIBUTE_REPARSE_POINT`: a link or junction, never followed.
const REPARSE_POINT: u32 = 0x400;
/// System32 `expand.exe`, as `perfy-msi-lint` uses it for the same cabinets.
const EXPAND: &str = r"C:\Windows\System32\expand.exe";
/// The first bytes of a compound file and of a cabinet.
const COMPOUND: [u8; 4] = [0xD0, 0xCF, 0x11, 0xE0];
const CABINET: &[u8] = b"MSCF";

fn is_reparse_point(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & REPARSE_POINT != 0
}

/// The files under `root` (itself when it is a file), each with the name it is shown by: `shown` and the path
/// below it. A link or junction is a problem and is never followed.
fn walk(root: &Path, shown: &str, out: &mut Vec<(PathBuf, String)>, problems: &mut Vec<String>) {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) => return problems.push(format!("{shown}: {e}")),
    };
    if is_reparse_point(&meta) {
        return problems.push(format!("{shown}: a link or junction, not followed"));
    }
    if meta.is_file() {
        return out.push((root.to_path_buf(), shown.to_owned()));
    }
    let mut children: Vec<PathBuf> = match std::fs::read_dir(root) {
        Ok(r) => r.filter_map(Result::ok).map(|e| e.path()).collect(),
        Err(e) => return problems.push(format!("{shown}: {e}")),
    };
    children.sort();
    for child in children {
        let name = child
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        walk(&child, &format!("{shown}\\{name}"), out, problems);
    }
}

/// Expands a cabinet into the existing folder `into` with System32 `expand.exe`.
pub fn expand_cabinet(cab: &Path, into: &Path) -> Result<(), String> {
    let status = Command::new(EXPAND)
        .arg(cab)
        .arg("-F:*")
        .arg(into)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("cannot run expand.exe: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("expand.exe could not expand it".to_owned())
    }
}

/// Adds the problem of `what` when `content` holds an identifier.
fn note(problems: &mut Vec<String>, what: &str, content: &[u8], ids: &[Identifier]) {
    let found = found_in(content, ids);
    if !found.is_empty() {
        problems.push(format!("{what} contains: {}", found.join(", ")));
    }
}

/// Writes a cabinet stream into `work` and expands it; the files it holds.
fn expanded(
    bytes: &[u8],
    work: &Path,
    n: usize,
    shown: &str,
) -> Result<Vec<(PathBuf, String)>, String> {
    let cab = work.join(format!("cabinet-{n}.cab"));
    let into = work.join(format!("cabinet-{n}"));
    std::fs::write(&cab, bytes).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
    expand_cabinet(&cab, &into)?;
    let (mut files, mut problems) = (Vec::new(), Vec::new());
    walk(&into, shown, &mut files, &mut problems);
    match problems.into_iter().next() {
        Some(p) => Err(p),
        None => Ok(files),
    }
}

/// The artefact leak check (SG6-10, SG6D-F09) with the given identifiers: every file under `paths` (files or
/// folders); a compound file (a Windows Installer package: tables, summary information, binaries, cabinets) also
/// stream by stream, each stream whole; a stream that is a cabinet is expanded into a folder of `work` (emptied
/// first) and each file it holds is checked. A file, stream or cabinet that cannot be read is a problem. The
/// problems name the file, stream or cabinet file and the categories found, never a value; names are shown from
/// the last part of each path given, so that a profile folder in that path is not printed.
pub fn check_artefacts(
    paths: &[PathBuf],
    work: &Path,
    ids: &[Identifier],
) -> (Vec<String>, Checked) {
    let mut problems = Vec::new();
    let mut checked = Checked::default();
    let _ = std::fs::remove_dir_all(work);
    if let Err(e) = std::fs::create_dir_all(work) {
        return (
            vec![format!("the work folder cannot be created: {e}")],
            checked,
        );
    }
    let mut files = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let shown = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("argument {}", i + 1));
        walk(path, &shown, &mut files, &mut problems);
    }
    for (path, shown) in files {
        let content = match std::fs::read(&path) {
            Ok(c) => c,
            Err(e) => {
                problems.push(format!("{shown}: {e}"));
                continue;
            }
        };
        checked.files += 1;
        note(&mut problems, &shown, &content, ids);
        if !content.starts_with(&COMPOUND) {
            continue;
        }
        // One stream at a time: only the stream being checked is held (N3-SG6R-04).
        let read = crate::cfb::for_each_stream(&content, |s| {
            check_stream(&s, &shown, work, ids, &mut problems, &mut checked);
        });
        if let Err(e) = read {
            problems.push(format!("{shown}: unreadable compound file: {e}"));
        }
    }
    (problems, checked)
}

/// One stream of the compound file `shown`: checked whole, and expanded into `work` when it is a cabinet, each file
/// it holds checked.
fn check_stream(
    s: &crate::cfb::Stream,
    shown: &str,
    work: &Path,
    ids: &[Identifier],
    problems: &mut Vec<String>,
    checked: &mut Checked,
) {
    checked.streams += 1;
    let what = format!("{shown} stream {:?}", crate::cfb::msi_name(&s.name));
    note(problems, &what, &s.bytes, ids);
    if !s.bytes.starts_with(CABINET) {
        return;
    }
    checked.cabinets += 1;
    match expanded(&s.bytes, work, checked.cabinets, &what) {
        Err(e) => problems.push(format!("{what}: cabinet not expanded: {e}")),
        Ok(inner) => {
            for (file, file_shown) in inner {
                checked.cabinet_files += 1;
                match std::fs::read(&file) {
                    Ok(c) => note(problems, &file_shown, &c, ids),
                    Err(e) => problems.push(format!("{file_shown}: {e}")),
                }
            }
        }
    }
}

/// `cargo xtask leakcheck --artefacts <path>...`: [`check_artefacts`] with this machine's identifiers, the work
/// folder `target\leakcheck`; prints what was checked.
pub fn leakcheck_artefacts(repo: &Path, paths: &[PathBuf]) -> Vec<String> {
    if paths.is_empty() {
        return vec!["--artefacts needs at least one file or folder".to_owned()];
    }
    let ids = match read_identifiers() {
        Ok(ids) => ids,
        Err(e) => return vec![e],
    };
    let (problems, c) = check_artefacts(paths, &repo.join("target").join("leakcheck"), &ids);
    println!(
        "leakcheck: artefacts: {} file(s), {} stream(s), {} cabinet(s) holding {} file(s) checked",
        c.files, c.streams, c.cabinets, c.cabinet_files
    );
    problems
}

/// Scrubs the given files in place.
pub fn scrub(paths: &[String]) -> bool {
    let ids = match read_identifiers() {
        Ok(ids) => ids,
        Err(e) => {
            eprintln!("scrub: {e}");
            return false;
        }
    };
    let mut ok = true;
    for path in paths {
        match std::fs::read(path) {
            Ok(mut content) => {
                let n = scrub_bytes(&mut content, &ids);
                if let Err(e) = std::fs::write(path, &content) {
                    eprintln!("scrub: {path}: {e}");
                    ok = false;
                } else {
                    println!("scrub: {path}: {n} replacement(s)");
                }
            }
            Err(e) => {
                eprintln!("scrub: {path}: {e}");
                ok = false;
            }
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> Vec<Identifier> {
        parse_identifiers(
            "user name\tAlicePerfy\nsystem UUID\t12345678-ABCD-EF01-2345-6789ABCDEF01\n\
             board serial number\tDefault string\nMAC address\t00:1A:2B:3C:4D:5E\ndisk serial number\t0000000000\n\
             computer name\tQZ7K\nmemory serial number\t8A1B2C3D\nvolume serial number\t5F6E7D8C\n\
             git e-mail\tsomeone@example.invalid\n",
        )
        .0
    }

    #[test]
    fn placeholders_and_too_short_values_are_ignored_and_failed_queries_reported() {
        let (ids, failed) = parse_identifiers(
            "board serial number\tDefault string\nuser name\tab\n!\tBIOS serial number\n",
        );
        assert!(ids.is_empty());
        assert_eq!(failed, ["BIOS serial number"]);
        assert!(!meaningful("FFFFFFFFFFFF"));
        assert!(meaningful("QZ7K"));
    }

    #[test]
    fn the_query_reads_every_category() {
        for category in CATEGORIES {
            assert!(QUERY.contains(&format!("Emit '{category}'")), "{category}");
        }
    }

    #[test]
    fn mac_addresses_match_in_every_spelling() {
        let ids = ids();
        for text in [
            "mac 00-1a-2b-3c-4d-5e",
            "mac 001A2B3C4D5E",
            "mac 00:1A:2B:3C:4D:5E",
        ] {
            assert_eq!(found_in(text.as_bytes(), &ids), ["MAC address"], "{text}");
        }
    }

    #[test]
    fn identifiers_are_found_case_insensitively_in_ascii_and_mixed_case_utf16() {
        let ids = ids();
        assert_eq!(found_in(b"C:\\Users\\alicePERFY\\x", &ids), ["user name"]);
        assert_eq!(found_in(&utf16le("path aLiCePeRfY"), &ids), ["user name"]);
        assert!(found_in(b"nothing to see", &ids).is_empty());
    }

    #[test]
    fn short_identifiers_match_only_as_whole_tokens() {
        let ids = ids();
        assert_eq!(found_in(b"host qz7k joined", &ids), ["computer name"]);
        assert_eq!(found_in(b"\\\\QZ7K\\share", &ids), ["computer name"]);
        assert_eq!(
            found_in(&utf16le("Computer: Qz7k."), &ids),
            ["computer name"]
        );
        assert!(found_in(b"xqz7k qz7kx 1qz7k", &ids).is_empty());
        assert!(found_in(&utf16le("aqz7kb"), &ids).is_empty());
    }

    #[test]
    fn uuid_volume_escaped_and_raw_forms_are_found() {
        let ids = ids();
        assert_eq!(
            found_in(b"uuid 12345678abcdef0123456789abcdef01", &ids),
            ["system UUID"]
        );
        assert_eq!(
            found_in(b"Volume Serial Number is 5F6E-7D8C", &ids),
            ["volume serial number"]
        );
        assert_eq!(
            found_in(&[0, 0x8C, 0x7D, 0x6E, 0x5F, 0], &ids),
            ["volume serial number"]
        );
        assert_eq!(
            found_in(&[7, 0x8A, 0x1B, 0x2C, 0x3D, 7], &ids),
            ["memory serial number"]
        );
        assert_eq!(
            found_in(b"user someone%40example.invalid", &ids),
            ["git e-mail"]
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("perfy-leak-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// SG6D-F09: every file under the paths given is checked; a problem names the file below the last part of the
    /// path given and the category, never the value.
    #[test]
    fn artefact_files_and_folders_are_checked_without_printing_values() {
        let ids = ids();
        let dir = scratch("files");
        std::fs::write(
            dir.join("a.txt"),
            b"panicked at C:\\Users\\AlicePerfy\\.cargo\\registry",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("b.bin"), utf16le("host qz7k")).unwrap();
        std::fs::write(dir.join("c.txt"), b"nothing to see").unwrap();
        let (problems, checked) =
            check_artefacts(std::slice::from_ref(&dir), &scratch("files-work"), &ids);
        let root = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            problems,
            [
                format!("{root}\\a.txt contains: user name"),
                format!("{root}\\sub\\b.bin contains: computer name")
            ]
        );
        assert_eq!(checked.files, 3);
        assert!(
            !problems
                .iter()
                .any(|p| p.contains("AlicePerfy") || p.to_ascii_lowercase().contains("qz7k"))
        );
        let missing = check_artefacts(&[dir.join("absent")], &scratch("files-work2"), &ids).0;
        assert_eq!(missing.len(), 1, "{missing:?}");
    }

    /// SG6D-F09: a compound file (a package) is also checked stream by stream, each stream whole.
    #[test]
    fn the_streams_of_a_compound_file_are_checked() {
        let ids = ids();
        let dir = scratch("cfb");
        let file = crate::cfb::tests::compound(&[
            ("Property", b"Manufacturer\0Perfy\0Author AlicePerfy"),
            ("Clean", &[0u8; 4200]),
        ]);
        std::fs::write(dir.join("p.msi"), &file).unwrap();
        let (problems, checked) = check_artefacts(&[dir.join("p.msi")], &scratch("cfb-work"), &ids);
        assert_eq!(
            problems,
            [
                "p.msi contains: user name",
                "p.msi stream \"Property\" contains: user name"
            ]
        );
        assert_eq!(
            (checked.files, checked.streams, checked.cabinets),
            (1, 2, 0)
        );
        std::fs::write(dir.join("broken.msi"), &file[..1024]).unwrap();
        let broken = check_artefacts(&[dir.join("broken.msi")], &scratch("cfb-work2"), &ids).0;
        assert!(
            broken
                .iter()
                .any(|p| p.contains("unreadable compound file")),
            "{broken:?}"
        );
    }

    /// SG6D-F09: a cabinet stream is expanded with System32 expand.exe and the files it holds are checked (the
    /// cabinet is built with System32 makecab.exe, compressed, so its raw bytes need not show the value).
    #[test]
    fn os_a_cabinet_stream_is_expanded_and_its_files_checked() {
        let ids = ids();
        let dir = scratch("cab");
        std::fs::write(
            dir.join("payload.txt"),
            b"uuid 12345678-abcd-ef01-2345-6789abcdef01 in a payload",
        )
        .unwrap();
        let status = Command::new(r"C:\Windows\System32\makecab.exe")
            .arg("payload.txt")
            .arg("payload.cab")
            .current_dir(&dir)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let cab = std::fs::read(dir.join("payload.cab")).unwrap();
        let file = crate::cfb::tests::compound(&[("cab1", &cab)]);
        std::fs::write(dir.join("p.msi"), &file).unwrap();
        let (problems, checked) = check_artefacts(&[dir.join("p.msi")], &scratch("cab-work"), &ids);
        // expand.exe names the file of a one-file cabinet after the cabinet; only the content matters here.
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("p.msi stream \"cab1\"\\")
                    && p.ends_with(" contains: system UUID")),
            "{problems:?}"
        );
        assert_eq!((checked.cabinets, checked.cabinet_files), (1, 1));
    }

    #[test]
    fn scrub_keeps_length_and_removes_every_occurrence() {
        let ids = ids();
        let original =
            b"user=AlicePerfy uuid=12345678-abcd-ef01-2345-6789abcdef01 host QZ7K again ALICEPERFY"
                .to_vec();
        let mut content = original.clone();
        let n = scrub_bytes(&mut content, &ids);
        assert_eq!(n, 4);
        assert_eq!(content.len(), original.len());
        assert!(found_in(&content, &ids).is_empty());
        let mut wide = utf16le("x AlicePerfy y qz7k");
        assert_eq!(scrub_bytes(&mut wide, &ids), 2);
        assert!(found_in(&wide, &ids).is_empty());
        assert_eq!(wide.len(), utf16le("x AlicePerfy y qz7k").len());
    }
}
