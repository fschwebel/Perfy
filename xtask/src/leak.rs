//! Repository privacy checks.
//!
//! `leakcheck` fails if an identifier of this machine or of its user appears in a file of the git index
//! (what a commit contains); `scrub` replaces those identifiers in fixture files with same-length
//! placeholders, and with `--report` also a tester's identifiers in a hardware report, by their shape
//! ([`crate::reportscrub`]); `scrub --check` writes nothing. Identifiers are read at run time with narrowly
//! targeted queries, kept in memory only and never printed: messages name the category, never the value.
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
    files_problems(&files, &ids)
}

/// The problems of the files of `files` (the index, or a committed tree: `cargo xtask snapshot` scans the tree it
/// publishes) whose path or content holds one of `ids`, named by category, never by value: a path that holds one
/// is shown with each value replaced by `X` ([`scrub_bytes`]). No identifier is a problem, not a passing check:
/// nothing would be looked for (BC-21).
pub fn files_problems(files: &[crate::index::IndexFile], ids: &[Identifier]) -> Vec<String> {
    if ids.is_empty() {
        return vec!["no machine identifier to check the files against".to_owned()];
    }
    let mut out = Vec::new();
    for f in files {
        // The path is committed and published with the content (BC-2600).
        let in_path = found_in(f.path.as_bytes(), ids);
        let shown = if in_path.is_empty() {
            f.path.clone()
        } else {
            let mut path = f.path.as_bytes().to_vec();
            scrub_bytes(&mut path, ids);
            let shown = String::from_utf8_lossy(&path).into_owned();
            out.push(format!(
                "{shown}: the path contains: {}",
                in_path.join(", ")
            ));
            shown
        };
        let in_content = found_in(&f.content, ids);
        if !in_content.is_empty() {
            out.push(format!("{shown} contains: {}", in_content.join(", ")));
        }
    }
    out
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
/// the last part of each path given, so that a profile folder in that path is not printed. No identifier is a
/// problem, not a passing check (BC-21).
pub fn check_artefacts(
    paths: &[PathBuf],
    work: &Path,
    ids: &[Identifier],
) -> (Vec<String>, Checked) {
    let mut problems = Vec::new();
    let mut checked = Checked::default();
    if ids.is_empty() {
        problems.push("no machine identifier to check the artefacts against".to_owned());
        return (problems, checked);
    }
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

/// The options of `cargo xtask scrub [--report] [--check] <file>...`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ScrubArgs {
    /// Each file is a hardware report (`perfy report --hardware`): one that is not of format 1 or was written with
    /// `--no-redact` is refused, and the tester's identifiers are replaced too ([`crate::reportscrub`]).
    pub report: bool,
    /// Nothing is written; a file that holds an identifier is a problem.
    pub check: bool,
    pub paths: Vec<String>,
}

pub fn parse_scrub(args: &[String]) -> Result<ScrubArgs, String> {
    let mut a = ScrubArgs::default();
    for arg in args {
        match arg.as_str() {
            "--report" if !a.report => a.report = true,
            "--check" if !a.check => a.check = true,
            o if o.starts_with("--") => return Err(format!("unknown or repeated option {o:?}")),
            path => a.paths.push(path.to_owned()),
        }
    }
    if a.paths.is_empty() {
        return Err("no file given: scrub [--report] [--check] <file>...".to_owned());
    }
    Ok(a)
}

/// `cargo xtask scrub`: [`scrub_files`] with this machine's identifiers.
pub fn scrub(args: &[String]) -> bool {
    let a = match parse_scrub(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("scrub: {e}");
            return false;
        }
    };
    let ids = match read_identifiers() {
        Ok(ids) => ids,
        Err(e) => {
            eprintln!("scrub: {e}");
            return false;
        }
    };
    let (done, problems) = scrub_files(&a, &ids);
    for line in &done {
        println!("scrub: {line}");
    }
    for p in &problems {
        eprintln!("scrub: {p}");
    }
    problems.is_empty()
}

/// Scrubs the files of `a` in place, or checks them with `--check`: what was done per file, and the problems (a
/// file that cannot be read or written, a refused report, an identifier found), which name the file, the
/// category or class and the line, never a value. No identifier is a problem, not a passing check (BC-21).
pub fn scrub_files(a: &ScrubArgs, ids: &[Identifier]) -> (Vec<String>, Vec<String>) {
    if ids.is_empty() {
        return (
            Vec::new(),
            vec!["no machine identifier to check the files against".to_owned()],
        );
    }
    let (mut done, mut problems) = (Vec::new(), Vec::new());
    for path in &a.paths {
        match scrub_file(path, a, ids) {
            Ok(line) => done.push(format!("{path}: {line}")),
            Err(found) => problems.extend(found.into_iter().map(|p| format!("{path}: {p}"))),
        }
    }
    (done, problems)
}

/// One file of [`scrub_files`]: what was done, or the problems.
fn scrub_file(path: &str, a: &ScrubArgs, ids: &[Identifier]) -> Result<String, Vec<String>> {
    let mut content = std::fs::read(path).map_err(|e| vec![e.to_string()])?;
    let text = if a.report {
        // Windows PowerShell 5.1 writes the output of `>` as UTF-16LE with a byte order mark (N4-TLS-11).
        if content.starts_with(&[0xFF, 0xFE]) || content.starts_with(&[0xFE, 0xFF]) {
            return Err(vec![
                "UTF-16 text, not read as a hardware report: convert it to UTF-8 (Windows PowerShell 5.1 \
                 writes the output of > as UTF-16; perfy report --hardware --out <file> writes UTF-8)"
                    .to_owned(),
            ]);
        }
        let text = String::from_utf8(content.clone())
            .map_err(|_| vec!["not UTF-8 text, so not a hardware report".to_owned()])?;
        if let Some(problem) = crate::reportscrub::refusal(&text) {
            return Err(vec![problem]);
        }
        Some(text)
    } else {
        None
    };
    if a.check {
        let mut found: Vec<String> = Vec::new();
        let categories = found_in(&content, ids);
        if !categories.is_empty() {
            found.push(format!("contains: {}", categories.join(", ")));
        }
        if let Some(text) = &text {
            found.extend(crate::reportscrub::check_report(text));
        }
        return if found.is_empty() {
            Ok("checked, no identifier found".to_owned())
        } else {
            Err(found)
        };
    }
    let machine = scrub_bytes(&mut content, ids);
    if text.is_none() {
        std::fs::write(path, &content).map_err(|e| vec![e.to_string()])?;
        return Ok(format!("{machine} replacement(s)"));
    }
    // This machine's values became `X` runs, so the text is still UTF-8 unless a raw serial-number pattern
    // matched inside a character: that character is then replaced.
    let text = String::from_utf8_lossy(&content);
    let (scrubbed, replaced) = crate::reportscrub::scrub_report(&text).map_err(|e| vec![e])?;
    let left = crate::reportscrub::check_report(&scrubbed);
    if !left.is_empty() {
        return Err(left
            .into_iter()
            .map(|p| format!("still holds an identifier after scrubbing, nothing written: {p}"))
            .collect());
    }
    std::fs::write(path, scrubbed.as_bytes()).map_err(|e| vec![e.to_string()])?;
    let mut counts = vec![format!("this machine's identifiers {machine}")];
    for class in crate::reportscrub::CLASSES {
        let n = replaced.iter().filter(|(_, c)| *c == class.name).count();
        if n > 0 {
            counts.push(format!("{} {n}", class.name));
        }
    }
    Ok(format!(
        "{} replacement(s): {}",
        machine.saturating_add(replaced.len()),
        counts.join(", ")
    ))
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

    /// N4-LIC-04: the path of each file is checked as well as its content (with the same token rule for short
    /// values), and a path that holds an identifier is shown with the value replaced, never as it is (BC-2600).
    #[test]
    fn identifiers_in_a_path_are_found_and_never_shown() {
        let file = |path: &str, content: &[u8]| crate::index::IndexFile {
            path: path.to_owned(),
            content: content.to_vec(),
        };
        let files = [
            file("docs/AlicePerfy-notes.md", b"clean"),
            file("logs/qz7k/run.txt", b"host qz7k"),
            file("docs/qz7kx.md", b"clean"),
        ];
        assert_eq!(
            files_problems(&files, &ids()),
            [
                "docs/XXXXXXXXXX-notes.md: the path contains: user name",
                "logs/XXXX/run.txt: the path contains: computer name",
                "logs/XXXX/run.txt contains: computer name",
            ]
        );
    }

    /// A file scan without identifiers reports that, instead of passing every file unchecked (BC-21).
    #[test]
    fn a_file_scan_without_identifiers_is_a_problem() {
        let files = [crate::index::IndexFile {
            path: "a.txt".to_owned(),
            content: b"host qz7k".to_vec(),
        }];
        assert_eq!(
            files_problems(&files, &ids()),
            ["a.txt contains: computer name"]
        );
        assert_eq!(
            files_problems(&files, &[]),
            ["no machine identifier to check the files against"]
        );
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
        // Without identifiers nothing would be looked for: a problem, not a pass (BC-21).
        let (none, nothing) =
            check_artefacts(std::slice::from_ref(&dir), &scratch("files-work3"), &[]);
        assert_eq!(
            none,
            ["no machine identifier to check the artefacts against"]
        );
        assert_eq!(nothing, Checked::default());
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

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn scrub_options_are_parsed() {
        assert_eq!(
            parse_scrub(&strings(&["a.md"])).unwrap(),
            ScrubArgs {
                report: false,
                check: false,
                paths: strings(&["a.md"]),
            }
        );
        assert_eq!(
            parse_scrub(&strings(&["--check", "a.md", "--report", "b.md"])).unwrap(),
            ScrubArgs {
                report: true,
                check: true,
                paths: strings(&["a.md", "b.md"]),
            }
        );
        for wrong in [
            &[][..],
            &["--report"],
            &["--fix", "a.md"],
            &["--check", "--check", "a.md"],
        ] {
            assert!(parse_scrub(&strings(wrong)).is_err(), "{wrong:?}");
        }
    }

    /// A hardware report with a tester's identifiers (lines 14 and 15) and this machine's (line 16).
    fn mixed_report() -> String {
        crate::reportscrub::tests::report(
            "## Inventory\n\
             - display.0.name: DELL U2723QE jdoe\\[@\\]example.org\n\
             - net.0.entity: net/\\{12345678-9abc-def0-1234-56789abcdef0\\}\n\
             - host: QZ7K, user AlicePerfy",
        )
    }

    fn report_file(name: &str, text: &str) -> (PathBuf, String) {
        let path = scratch(name).join("r.md");
        std::fs::write(&path, text).unwrap();
        let shown = path.to_string_lossy().into_owned();
        (path, shown)
    }

    fn args(report: bool, check: bool, path: &str) -> ScrubArgs {
        ScrubArgs {
            report,
            check,
            paths: vec![path.to_owned()],
        }
    }

    /// HR-4: `--report` replaces this machine's identifiers and the tester's, prints the count per class, and
    /// leaves a report that `--report --check` passes.
    #[test]
    fn a_report_is_scrubbed_of_this_machines_and_the_testers_identifiers() {
        let (path, p) = report_file("report", &mixed_report());
        let (done, problems) = scrub_files(&args(true, false, &p), &ids());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            done,
            [format!(
                "{p}: 4 replacement(s): this machine's identifiers 2, email 1, uuid 1"
            )]
        );
        let scrubbed = std::fs::read_to_string(&path).unwrap();
        for secret in ["AlicePerfy", "QZ7K", "jdoe", "12345678"] {
            assert!(!scrubbed.contains(secret), "{secret}");
        }
        assert!(scrubbed.contains(r"DELL U2723QE \<email\>"));
        assert_eq!(
            scrub_files(&args(true, true, &p), &ids()),
            (vec![format!("{p}: checked, no identifier found")], vec![])
        );
    }

    /// HR-4: a report written with `--no-redact`, or a text that is not a hardware report, is refused and left as
    /// it is, by the scrub and by the check.
    #[test]
    fn a_no_redact_report_or_another_text_is_refused_and_left_unchanged() {
        let no_redact = mixed_report().replace(
            "- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC \
             addresses, interface aliases)",
            "- Redaction: off (--no-redact): the report may contain identifiers",
        );
        for (name, text, why) in [
            ("noredact", no_redact.as_str(), "--no-redact"),
            (
                "notreport",
                "user AlicePerfy at jdoe@example.org\n",
                "not a Perfy hardware report",
            ),
        ] {
            let (path, p) = report_file(name, text);
            for check in [false, true] {
                let (done, problems) = scrub_files(&args(true, check, &p), &ids());
                assert!(done.is_empty(), "{done:?}");
                assert_eq!(problems.len(), 1, "{problems:?}");
                assert!(problems[0].starts_with(&format!("{p}: ")), "{problems:?}");
                assert!(problems[0].contains(why), "{problems:?}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            }
        }
        // UTF-16 text of ASCII characters is UTF-8 with NUL characters, and has no title line.
        let (_, p) = report_file("utf16", "");
        std::fs::write(&p, utf16le("# Perfy hardware report\n")).unwrap();
        let (_, problems) = scrub_files(&args(true, false, &p), &ids());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("not a Perfy hardware report"),
            "{problems:?}"
        );
        std::fs::write(&p, b"# Perfy hardware report\n\xe9t\xe9\n").unwrap();
        let (_, problems) = scrub_files(&args(true, false, &p), &ids());
        assert_eq!(
            problems,
            [format!("{p}: not UTF-8 text, so not a hardware report")]
        );
    }

    /// N4-TLS-11: a report saved with `>` in Windows PowerShell 5.1 is UTF-16LE with a byte order mark: the refusal
    /// names the encoding, and the file stays as it is.
    #[test]
    fn a_utf16_report_is_refused_with_its_encoding_named() {
        for bom in [[0xFF, 0xFE], [0xFE, 0xFF]] {
            let (path, p) = report_file(&format!("utf16bom{:02x}", bom[0]), "");
            let mut bytes = bom.to_vec();
            bytes.extend(utf16le(&crate::reportscrub::tests::report("## Inventory")));
            std::fs::write(&path, &bytes).unwrap();
            for check in [false, true] {
                let (done, problems) = scrub_files(&args(true, check, &p), &ids());
                assert!(done.is_empty(), "{done:?}");
                assert_eq!(problems.len(), 1, "{problems:?}");
                assert!(
                    problems[0].contains("UTF-16 text")
                        && problems[0].contains("convert it to UTF-8"),
                    "{problems:?}"
                );
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
        }
    }

    /// N4-TLS-01: a redacted report followed by notes in UTF-16LE (Windows PowerShell 5.1 `>>`) or by a second report
    /// written with `--no-redact` is refused by the scrub and by the check, and the file stays as it is.
    #[test]
    fn a_report_with_a_part_appended_is_refused_and_left_unchanged() {
        let report =
            crate::reportscrub::tests::report("## Inventory\n- display.0.name: DELL U2723QE");
        let mut utf16 = report.clone().into_bytes();
        utf16.extend(utf16le(
            "contact jdoe@example.org on DESKTOP-K3J5L8M, C:\\Users\\Jdoe\r\n",
        ));
        let no_redact = format!(
            "{report}# Perfy hardware report\n\n- Report: hardware, format 1\n\
             - Redaction: off (--no-redact): the report may contain identifiers\n\n\
             ## Inventory\n- net.0.alias: Marie Curie home\n"
        );
        for (name, bytes, why) in [
            ("utf16tail", utf16, "line 15: a raw U+0000 character"),
            (
                "noredacttail",
                no_redact.into_bytes(),
                "line 15: a second report",
            ),
        ] {
            let (path, p) = report_file(name, "");
            std::fs::write(&path, &bytes).unwrap();
            for check in [false, true] {
                let (done, problems) = scrub_files(&args(true, check, &p), &ids());
                assert!(done.is_empty(), "{done:?}");
                assert_eq!(problems.len(), 1, "{problems:?}");
                assert!(problems[0].contains(why), "{why}: {problems:?}");
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
        }
    }

    /// HR-4: `--check` writes nothing and names the categories of this machine's identifiers and, with
    /// `--report`, the line and class of the tester's, never a value.
    #[test]
    fn the_check_writes_nothing_and_names_lines_and_classes_never_values() {
        let text = mixed_report();
        let (path, p) = report_file("check", &text);
        let (done, problems) = scrub_files(&args(true, true, &p), &ids());
        assert!(done.is_empty(), "{done:?}");
        assert_eq!(
            problems,
            [
                format!("{p}: contains: user name, computer name"),
                format!("{p}: line 14: email"),
                format!("{p}: line 15: uuid"),
            ]
        );
        let (_, plain) = scrub_files(&args(false, true, &p), &ids());
        assert_eq!(plain, [format!("{p}: contains: user name, computer name")]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        for p in problems.iter().chain(&plain) {
            let shown = p.replacen(&path.to_string_lossy().into_owned(), "", 1);
            for secret in ["AlicePerfy", "QZ7K", "qz7k", "jdoe", "12345678"] {
                assert!(!shown.contains(secret), "{p}");
            }
        }
    }

    /// Without `--report`, `scrub` replaces this machine's identifiers with same-length placeholders, as before.
    #[test]
    fn without_report_the_scrub_replaces_this_machines_identifiers_only() {
        let (path, p) = report_file("plain", "user=AlicePerfy jdoe@example.org\n");
        let (done, problems) = scrub_files(&args(false, false, &p), &ids());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(done, [format!("{p}: 1 replacement(s)")]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "user=XXXXXXXXXX jdoe@example.org\n"
        );
        assert_eq!(
            scrub_files(&args(false, false, &p), &[]).1,
            ["no machine identifier to check the files against"]
        );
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
