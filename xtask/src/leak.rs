//! Repository privacy checks.
//!
//! `leakcheck` fails if an identifier of this machine or of its user appears in a file of the git index
//! (what a commit contains) or in a working-tree file that differs from it or is new and not ignored (item 228:
//! the gate runs before `git add`, so what the next commit will contain is often not staged yet); `scrub` replaces those identifiers in fixture files with same-length
//! placeholders, and with `--report` also a tester's identifiers in a hardware report, by their shape
//! ([`crate::reportscrub`]); `scrub --check` writes nothing. Identifiers are read at run time with narrowly
//! targeted queries, kept in memory only and never printed: messages name the category, never the value.
//!
//! Matching: case-insensitive in ASCII and UTF-16LE text; identifiers shorter than [`TOKEN_LEN`] characters
//! match only as whole tokens (no ASCII letter or digit right before or after), so that a short computer
//! name is checked without flagging every word that contains it. Variants: MAC address spellings, UUIDs
//! with and without hyphens and braces, volume serial numbers with the usual hyphen, percent-escaped forms
//! (entity keys) and the raw bytes of hexadecimal serial numbers.
//!
//! One exception (item 439, [`GIT_NAME_BEFORE`]): the git user name is accepted where `github.com/` comes right
//! before it and `/Perfy` right after it, the address of the project's issue form; everywhere else it is found.
//!
//! Device codes (#183, the privacy audit of 2026-11-09): the machine-specific last part of every present device's
//! instance ID (a generated `6&1a2b3c4&0&00000009` path, or a USB device's serial number) and each monitor's EDID
//! code (`ABC1234` and `ABC 1234`, the form the inventory writes; every monitor Windows has seen), so that a fixture copied from this machine is
//! caught as a serial number is.
//!
//! Private terms (#194): words that describe the user's personal activity (game titles and executables, personal
//! programs) are read from `%LOCALAPPDATA%\Perfy-dev\private-terms.txt`, outside the repository (one term per line,
//! `#` comments; no file means no terms). They are checked like identifiers under the category "private term" and
//! never printed; terms shorter than [`TERM_TOKEN_LEN`] characters match only as whole tokens. `leakcheck
//! --message <file>` applies the identifiers and the terms to a commit message.
//!
//! Document terms (item 415): a line `doc: <term>` holds a term that only documents and commit messages must not
//! contain, under the category "private document term": the model name of a part of the development PC, which
//! code, test data and goldens may hold (AGENTS.md section 8). It applies to the Markdown and text documents of
//! [`is_document`] and to commit messages, never to other files or to build artefacts; a plain line applies
//! everywhere, as before.
//!
//! Conversation records (item 240): files and messages are also checked for a dated record of the exchange with
//! the owner ([`crate::conversation`]), reported by line number, never by text.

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
    "device instance ID",
    "monitor EDID code",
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
$pnp = { Get-CimInstance Win32_PnPEntity -Property PNPDeviceID, PNPClass }
Emit 'device instance ID' {
    foreach ($d in @(& $pnp)) {
        $s = ([string]$d.PNPDeviceID).Split('\')
        if ($s.Count -lt 3) { continue }
        $last = $s[$s.Count - 1]
        # A generated path of depth 1 to 3 (`3&11583659&0&10`) derives from the PCI or ACPI root and is the same on
        # most PCs; deeper ones carry this machine's slot path.
        if ($last -match '^[1-3]&') { continue }
        if ($last.Contains('&') -or ($s[0] -like 'USB*' -and $last.Length -ge 8)) { $last }
    }
}
Emit 'monitor EDID code' {
    # Every monitor Windows has seen (Enum\DISPLAY keeps disconnected and sleeping ones), not only present ones.
    foreach ($k in @(Get-ChildItem -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Enum\DISPLAY' -ErrorAction SilentlyContinue)) {
        $c = [string]$k.PSChildName
        if ($c.Length -eq 7 -and $c -notlike 'Default*') {
            $c
            $c.Substring(0, 3) + ' ' + $c.Substring(3)
        }
    }
}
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
    let out = crate::gaterun::output_within(
        crate::powershell::shell_command("pwsh.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            .arg("-EncodedCommand")
            .arg(encoded_command(QUERY)),
        crate::gaterun::TOOL_LIMIT,
    )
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

/// The category of a private term: a word that describes the user's personal activity (a game, a personal program),
/// listed outside the repository by [`private_terms_path`].
pub const PRIVATE_TERM: &str = "private term";

/// The category of the git user name (`git config user.name`, see [`QUERY`]).
pub const GIT_USER_NAME: &str = "git user name";

/// The one exception to the rule that no identifier appears in the repository (item 439): the git user name is the
/// account name of Perfy's project page, and Perfy's "Hardware support" button and `perfy report --hardware` name the
/// address of its issue form, `https://github.com/<account>/Perfy/issues/new?...`. An occurrence of the git user name
/// is accepted only when [`GIT_NAME_BEFORE`] comes immediately before it and [`GIT_NAME_AFTER`] immediately after it
/// (any letter case, ASCII or UTF-16LE text), as in that address. The same name anywhere else, and every other
/// identifier, is still found, and nothing is ever printed about either.
pub const GIT_NAME_BEFORE: &str = "github.com/";

/// The text that must follow the git user name for the exception ([`GIT_NAME_BEFORE`]).
pub const GIT_NAME_AFTER: &str = "/Perfy";

/// The category of a document term: a private term read from a `doc:` line ([`DOC_PREFIX`]), which applies only
/// to documents ([`is_document`]) and commit messages.
pub const PRIVATE_DOC_TERM: &str = "private document term";

/// The prefix of a line of the private terms file whose term applies only to documents and commit messages.
pub const DOC_PREFIX: &str = "doc:";

/// Private terms shorter than this match only as whole tokens (`Lab 2` is not found in `collab 2`).
pub const TERM_TOKEN_LEN: usize = 9;

/// `%LOCALAPPDATA%\Perfy-dev\private-terms.txt`: outside the repository, never committed; `None` without
/// `LOCALAPPDATA`.
pub fn private_terms_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("Perfy-dev").join("private-terms.txt"))
}

/// The private terms of a terms file's text: one term per line, surrounding blanks ignored, empty lines and lines
/// starting with `#` skipped; a line starting with [`DOC_PREFIX`] holds a document term ([`PRIVATE_DOC_TERM`]), the
/// blanks after the prefix ignored. A term too short to be checked is a problem named by its line number, never by
/// its value.
pub fn parse_private_terms(text: &str) -> (Vec<Identifier>, Vec<String>) {
    let mut terms = Vec::new();
    let mut problems = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (category, term) = match line.strip_prefix(DOC_PREFIX) {
            Some(rest) => (PRIVATE_DOC_TERM, rest.trim()),
            None => (PRIVATE_TERM, line),
        };
        if meaningful(term) {
            terms.push(Identifier {
                category: category.to_owned(),
                value: term.to_owned(),
            });
        } else {
            problems.push(format!(
                "line {} of the private terms file is too short to be checked",
                n + 1
            ));
        }
    }
    (terms, problems)
}

/// The private terms of the file at `path`: none when the file does not exist; an error when it exists but cannot
/// be read, is not UTF-8 or holds a term too short to check.
pub fn read_private_terms_at(path: &Path) -> Result<Vec<Identifier>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("the private terms file cannot be read: {e}")),
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| "the private terms file is not UTF-8 text".to_owned())?;
    let (terms, problems) = parse_private_terms(&text);
    if problems.is_empty() {
        Ok(terms)
    } else {
        Err(problems.join("; "))
    }
}

/// This machine's identifiers and the private terms of [`private_terms_path`]: what the file, artefact, message and
/// snapshot checks look for.
pub fn read_identifiers_and_terms() -> Result<Vec<Identifier>, String> {
    let mut ids = read_identifiers()?;
    let path = private_terms_path()
        .ok_or("LOCALAPPDATA is not set, so the private terms file cannot be found")?;
    ids.extend(read_private_terms_at(&path)?);
    Ok(ids)
}

/// The token length below which a value of `category` matches only as a whole token.
fn token_len(category: &str) -> usize {
    if category == PRIVATE_TERM || category == PRIVATE_DOC_TERM {
        TERM_TOKEN_LEN
    } else {
        TOKEN_LEN
    }
}

/// The suffix [`leakcheck`] gives the path of a working-tree change that is not staged yet.
const WORKING_TREE: &str = " (working tree)";

/// Folders that hold test data and goldens: a text file below one of them is not a document.
const TEST_DATA_FOLDERS: &[&str] = &["tests", "test", "fixtures", "golden", "goldens", "expected"];

/// Whether the repository path `path` (forward slashes, [`WORKING_TREE`] suffix allowed) is a document, which the
/// document terms ([`PRIVATE_DOC_TERM`]) apply to: a Markdown (`.md`) or text (`.txt`) file, unless it lies below
/// a folder of test data or goldens ([`TEST_DATA_FOLDERS`]), or is a text file below a `src` folder (data that code
/// reads, such as xtask's HWiNFO map). A README is a document wherever it lies. Code, test data, goldens and every
/// other file are not documents.
pub fn is_document(path: &str) -> bool {
    let path = path.strip_suffix(WORKING_TREE).unwrap_or(path);
    let mut parts: Vec<String> = path
        .split(['/', '\\'])
        .map(str::to_ascii_lowercase)
        .collect();
    let Some(name) = parts.pop() else {
        return false;
    };
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let text = match ext {
        "md" => false,
        "txt" => true,
        _ => return false,
    };
    if stem == "readme" {
        return true;
    }
    !parts
        .iter()
        .any(|f| TEST_DATA_FOLDERS.contains(&f.as_str()) || (text && f == "src"))
}

/// The identifiers of `ids` that apply to every file: all but the document terms.
fn every_file_ids(ids: &[Identifier]) -> Vec<Identifier> {
    ids.iter()
        .filter(|i| i.category != PRIVATE_DOC_TERM)
        .cloned()
        .collect()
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
    /// The text, in the pattern's own encoding, that must come right before and right after an occurrence for it
    /// to be accepted ([`GIT_USER_NAME`], [`GIT_NAME_BEFORE`], [`GIT_NAME_AFTER`]); `None`: no occurrence is accepted.
    accepted_between: Option<(Vec<u8>, Vec<u8>)>,
}

impl Pattern<'_> {
    /// Whether the occurrence of the needle at `at` in `haystack` is the one the exception accepts: `github.com/`
    /// right before it and `/Perfy` right after it, in any letter case (the folded haystack is lowercase). Any other
    /// context, and any other identifier, is not accepted.
    fn accepted_at(&self, haystack: &[u8], at: usize) -> bool {
        let Some((before, after)) = &self.accepted_between else {
            return false;
        };
        let end = at + self.needle.len();
        haystack.get(..at).is_some_and(|h| h.ends_with(before))
            && haystack.get(end..).is_some_and(|h| h.starts_with(after))
    }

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
            let token = lower.len() < token_len(&id.category);
            let accepted = |wide: bool| {
                (id.category == GIT_USER_NAME).then(|| {
                    let (before, after) = (
                        GIT_NAME_BEFORE.to_ascii_lowercase(),
                        GIT_NAME_AFTER.to_ascii_lowercase(),
                    );
                    if wide {
                        (utf16le(&before), utf16le(&after))
                    } else {
                        (before.into_bytes(), after.into_bytes())
                    }
                })
            };
            out.push(Pattern {
                category: &id.category,
                needle: utf16le(&lower),
                folded: true,
                wide: true,
                token,
                accepted_between: accepted(true),
            });
            out.push(Pattern {
                category: &id.category,
                needle: lower.into_bytes(),
                folded: true,
                wide: false,
                token,
                accepted_between: accepted(false),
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
                accepted_between: None,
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

/// Whether `p` matches in `haystack` at offset `at`, honouring the token boundaries.
fn matches_at(haystack: &[u8], at: usize, p: &Pattern<'_>) -> bool {
    let n = p.needle.len();
    let w = p.token_unit();
    n > 0
        && haystack.get(at..at + n) == Some(&p.needle[..])
        && (w == 0
            || ((at < w || !alnum_unit(haystack, at - w, w)) && !alnum_unit(haystack, at + n, w)))
        && !p.accepted_at(haystack, at)
}

/// Offsets where `p` matches in `haystack`, honouring the token boundaries.
fn matches(haystack: &[u8], p: &Pattern<'_>) -> Vec<usize> {
    let n = p.needle.len();
    if n == 0 || n > haystack.len() {
        return Vec::new();
    }
    (0..=haystack.len() - n)
        .filter(|&at| matches_at(haystack, at, p))
        .collect()
}

/// The patterns of one haystack kind (folded text or raw bytes), grouped by their first two bytes: the patterns
/// starting with the bytes `b0 b1` are `ids[starts[k]..starts[k + 1]]` with `k = b0 * 256 + b1`, in pattern order.
/// Patterns shorter than two bytes are in `short`, tried at every offset.
struct PrefixTable {
    starts: Vec<usize>,
    ids: Vec<usize>,
    short: Vec<usize>,
}

impl PrefixTable {
    fn new(patterns: &[Pattern<'_>], folded: bool) -> Self {
        let key = |p: &Pattern<'_>| usize::from(p.needle[0]) << 8 | usize::from(p.needle[1]);
        let mine = || {
            patterns
                .iter()
                .enumerate()
                .filter(move |(_, p)| p.folded == folded)
        };
        let mut starts = vec![0usize; 65537];
        for (_, p) in mine().filter(|(_, p)| p.needle.len() >= 2) {
            starts[key(p) + 1] += 1;
        }
        for k in 1..starts.len() {
            starts[k] += starts[k - 1];
        }
        let mut next = starts.clone();
        let mut ids = vec![0usize; starts[65536]];
        let mut short = Vec::new();
        for (i, p) in mine() {
            if p.needle.len() < 2 {
                short.push(i);
            } else {
                let k = key(p);
                ids[next[k]] = i;
                next[k] += 1;
            }
        }
        PrefixTable { starts, ids, short }
    }

    /// Marks in `hit` every pattern of the table that matches in `haystack`.
    fn scan(&self, haystack: &[u8], patterns: &[Pattern<'_>], hit: &mut [bool]) {
        for &i in &self.short {
            if !hit[i] && !matches(haystack, &patterns[i]).is_empty() {
                hit[i] = true;
            }
        }
        if self.ids.is_empty() {
            return;
        }
        for (at, pair) in haystack.windows(2).enumerate() {
            let k = usize::from(pair[0]) << 8 | usize::from(pair[1]);
            for &i in &self.ids[self.starts[k]..self.starts[k + 1]] {
                if !hit[i] && matches_at(haystack, at, &patterns[i]) {
                    hit[i] = true;
                }
            }
        }
    }
}

/// Every pattern of a set of identifiers, ready to search many files: one pass over each file (and one over its
/// ASCII-lowercased copy) finds every pattern, with the same matches as trying each pattern at every offset
/// ([`matches`]; a test compares both).
pub struct Matcher<'a> {
    patterns: Vec<Pattern<'a>>,
    folded: PrefixTable,
    raw: PrefixTable,
}

impl<'a> Matcher<'a> {
    pub fn new(ids: &'a [Identifier]) -> Self {
        let patterns = patterns(ids);
        let folded = PrefixTable::new(&patterns, true);
        let raw = PrefixTable::new(&patterns, false);
        Matcher {
            patterns,
            folded,
            raw,
        }
    }

    /// Categories of the identifiers found in `content`, in the order of their first matching pattern.
    pub fn found_in(&self, content: &[u8]) -> Vec<String> {
        let mut hit = vec![false; self.patterns.len()];
        self.folded
            .scan(&content.to_ascii_lowercase(), &self.patterns, &mut hit);
        self.raw.scan(content, &self.patterns, &mut hit);
        let mut found: Vec<String> = Vec::new();
        for (p, _) in self.patterns.iter().zip(&hit).filter(|(_, h)| **h) {
            if !found.iter().any(|c| c == p.category) {
                found.push(p.category.to_owned());
            }
        }
        found
    }
}

/// Categories of the identifiers found in `content`.
pub fn found_in(content: &[u8], ids: &[Identifier]) -> Vec<String> {
    Matcher::new(ids).found_in(content)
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

/// Leak check over the files of the git index and the working-tree changes not staged yet (item 228), with the
/// private terms; returns the problems (never the identifier values or the terms). Prints how long reading the
/// identifiers and scanning the files took.
pub fn leakcheck(repo: &std::path::Path) -> Vec<String> {
    let start = std::time::Instant::now();
    let ids = match read_identifiers_and_terms() {
        Ok(ids) => ids,
        Err(e) => return vec![e],
    };
    let read = start.elapsed().as_secs_f64();
    let mut files = match crate::index::files(repo) {
        Ok(f) => f,
        Err(e) => return vec![e],
    };
    match crate::index::worktree_changes(repo) {
        Ok(changed) => files.extend(changed.into_iter().map(|f| crate::index::IndexFile {
            path: format!("{}{WORKING_TREE}", f.path),
            content: f.content,
        })),
        Err(e) => return vec![e],
    }
    let listed = start.elapsed().as_secs_f64();
    let problems = files_problems(&files, &ids);
    println!(
        "leakcheck: identifiers read in {read:.1} s, the index read in {:.1} s, {} files scanned in {:.1} s",
        listed - read,
        files.len(),
        start.elapsed().as_secs_f64() - listed
    );
    problems
}

/// The problems of one file of [`files_problems`].
fn file_problems(
    f: &crate::index::IndexFile,
    matcher: &Matcher<'_>,
    ids: &[Identifier],
) -> Vec<String> {
    let mut out = Vec::new();
    // The path is committed and published with the content (BC-2600).
    let in_path = matcher.found_in(f.path.as_bytes());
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
    let in_content = matcher.found_in(&f.content);
    if !in_content.is_empty() {
        out.push(format!("{shown} contains: {}", in_content.join(", ")));
    }
    // R477-F6: a binary golden is committed as a hex dump, whose text no spelling of an identifier matches.
    if let Some(bytes) = hex_dump_bytes(&f.content) {
        let in_bytes = matcher.found_in(&bytes);
        if !in_bytes.is_empty() {
            out.push(format!(
                "{shown} contains, in the bytes of its hex dump: {}",
                in_bytes.join(", ")
            ));
        }
    }
    out.extend(crate::conversation::problem(&shown, &f.content));
    out.extend(crate::installs::problem(&shown, &f.content));
    out
}

/// R477-F6: the bytes of a hex dump as `perfy-testkit` writes binary goldens (`golden::hex_dump`: per line an
/// 8-digit hexadecimal offset, then 1 to 16 bytes as two hexadecimal digits each, separated by spaces); `None` for
/// any other content.
pub fn hex_dump_bytes(content: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(content).ok()?;
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    let mut bytes = Vec::new();
    let mut lines = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut fields = line.split_whitespace();
        let offset = fields.next()?;
        if offset.len() != 8 || !hex(offset) {
            return None;
        }
        let before = bytes.len();
        for field in fields {
            if field.len() != 2 || !hex(field) {
                return None;
            }
            bytes.push(u8::from_str_radix(field, 16).ok()?);
        }
        if !(1..=16).contains(&(bytes.len() - before)) {
            return None;
        }
        lines += 1;
    }
    (lines > 0).then_some(bytes)
}

/// Most threads that scan files at the same time (the gate runs the tests beside the leak check).
const SCAN_THREADS: usize = 8;

/// The problems of the files of `files` (the index, or a committed tree: `cargo xtask snapshot` scans the tree it
/// publishes) whose path or content holds one of `ids`, named by category, never by value: a path that holds one
/// is shown with each value replaced by `X` ([`scrub_bytes`]). The document terms of `ids` apply only to the
/// documents ([`is_document`]), path and content. The files are scanned by up to [`SCAN_THREADS`] threads; the
/// problems are in the order of `files`. No identifier is a problem, not a passing check: nothing would be looked
/// for (BC-21).
pub fn files_problems(files: &[crate::index::IndexFile], ids: &[Identifier]) -> Vec<String> {
    if ids.is_empty() {
        return vec!["no machine identifier to check the files against".to_owned()];
    }
    let documents = Matcher::new(ids);
    let everywhere = every_file_ids(ids);
    let others = Matcher::new(&everywhere);
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .clamp(1, SCAN_THREADS);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut per_file: Vec<Option<Vec<String>>> = vec![None; files.len()];
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(f) = files.get(i) else {
                            break;
                        };
                        let matcher = if is_document(&f.path) {
                            &documents
                        } else {
                            &others
                        };
                        done.push((i, file_problems(f, matcher, ids)));
                    }
                    done
                })
            })
            .collect();
        for worker in workers {
            // A worker that panicked leaves its files without a result, reported below (fails closed).
            if let Ok(done) = worker.join() {
                for (i, problems) in done {
                    per_file[i] = Some(problems);
                }
            }
        }
    });
    let mut out = Vec::new();
    for (f, problems) in files.iter().zip(per_file) {
        match problems {
            Some(p) => out.extend(p),
            None => {
                let mut path = f.path.as_bytes().to_vec();
                scrub_bytes(&mut path, ids);
                out.push(format!(
                    "{}: not scanned (a scan thread failed)",
                    String::from_utf8_lossy(&path)
                ));
            }
        }
    }
    out
}

/// The problems of a commit message `text`: the categories of the identifiers and private terms it holds, document
/// terms included, never a value. Every line is checked, `#` lines included (`git commit -F` keeps them). No
/// identifier is a problem, not a passing check (BC-21).
pub fn message_problems(text: &[u8], ids: &[Identifier]) -> Vec<String> {
    if ids.is_empty() {
        return vec!["no machine identifier to check the message against".to_owned()];
    }
    let found = found_in(text, ids);
    let mut out = Vec::new();
    if !found.is_empty() {
        out.push(format!("the commit message contains: {}", found.join(", ")));
    }
    out.extend(crate::conversation::problem("the commit message", text));
    out.extend(crate::installs::problem("the commit message", text));
    out
}

/// `cargo xtask leakcheck --message <file>`: [`message_problems`] for the message in `path`, with this machine's
/// identifiers and the private terms.
pub fn leakcheck_message(path: &Path) -> Vec<String> {
    let text = match std::fs::read(path) {
        Ok(t) => t,
        Err(e) => return vec![format!("the message file cannot be read: {e}")],
    };
    match read_identifiers_and_terms() {
        Ok(ids) => message_problems(&text, &ids),
        Err(e) => vec![e],
    }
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
fn note(problems: &mut Vec<String>, what: &str, content: &[u8], matcher: &Matcher<'_>) {
    let found = matcher.found_in(content);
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
/// the last part of each path given, so that a profile folder in that path is not printed. The document terms of
/// `ids` do not apply: a build artefact is code. No identifier is a problem, not a passing check (BC-21).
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
    let everywhere = every_file_ids(ids);
    let matcher = Matcher::new(&everywhere);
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
        note(&mut problems, &shown, &content, &matcher);
        if !content.starts_with(&COMPOUND) {
            continue;
        }
        // One stream at a time: only the stream being checked is held (N3-SG6R-04).
        let read = crate::cfb::for_each_stream(&content, |s| {
            check_stream(&s, &shown, work, &matcher, &mut problems, &mut checked);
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
    matcher: &Matcher<'_>,
    problems: &mut Vec<String>,
    checked: &mut Checked,
) {
    checked.streams += 1;
    let what = format!("{shown} stream {:?}", crate::cfb::msi_name(&s.name));
    note(problems, &what, &s.bytes, matcher);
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
                    Ok(c) => note(problems, &file_shown, &c, matcher),
                    Err(e) => problems.push(format!("{file_shown}: {e}")),
                }
            }
        }
    }
}

/// `cargo xtask leakcheck --artefacts <path>...`: [`check_artefacts`] with this machine's identifiers and the private
/// terms, the work folder `target\leakcheck`; prints what was checked.
pub fn leakcheck_artefacts(repo: &Path, paths: &[PathBuf]) -> Vec<String> {
    if paths.is_empty() {
        return vec!["--artefacts needs at least one file or folder".to_owned()];
    }
    let ids = match read_identifiers_and_terms() {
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
    /// Each file is a hardware report (`perfy report --hardware`): one that is not of format 1 or 2 or was written with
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

    /// The hex dump of `bytes` as `perfy-testkit`'s `golden::hex_dump` writes it.
    fn testkit_hex_dump(bytes: &[u8]) -> String {
        let mut out = String::new();
        for (i, chunk) in bytes.chunks(16).enumerate() {
            out.push_str(&format!("{:08x} ", i * 16));
            for b in chunk {
                out.push_str(&format!(" {b:02x}"));
            }
            out.push('\n');
        }
        out
    }

    /// R477-F6: an identifier in the bytes of a hex-dump golden is found, also when it is split across two dump
    /// lines and in UTF-16, while the dump's text holds no spelling of it; a file that is not a dump is scanned as
    /// before.
    #[test]
    fn an_identifier_in_the_bytes_of_a_hex_dump_golden_is_found() {
        let mut blob = vec![0u8; 14];
        blob.extend_from_slice(b"QZ7K");
        blob.extend_from_slice(&[0; 9]);
        blob.extend_from_slice(&utf16le("AlicePerfy"));
        let dump = testkit_hex_dump(&blob);
        assert!(dump.lines().next().expect("a line").ends_with(" 51 5a"));
        assert_eq!(hex_dump_bytes(dump.as_bytes()), Some(blob.clone()));
        let file = |path: &str, content: &[u8]| crate::index::IndexFile {
            path: path.to_owned(),
            content: content.to_vec(),
        };
        let files = [
            file("crates/x/tests/golden/frame.hex", dump.as_bytes()),
            file(
                "crates/x/tests/golden/clean.hex",
                testkit_hex_dump(b"nothing here").as_bytes(),
            ),
        ];
        assert_eq!(
            files_problems(&files, &ids()),
            [
                "crates/x/tests/golden/frame.hex contains, in the bytes of its hex dump: user name, computer name"
            ]
        );
        for not_a_dump in [
            "",
            "00000000  51 5a 37\nnot hex\n",
            "0000000  51\n",
            "00000000  515a\n",
            "00000000\n",
        ] {
            assert_eq!(
                hex_dump_bytes(not_a_dump.as_bytes()),
                None,
                "{not_a_dump:?}"
            );
        }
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

    /// A fake git user name beside the other fake identifiers (a short one too, which matches whole tokens only).
    fn ids_with_git_names(names: &[&str]) -> Vec<Identifier> {
        let mut all = ids();
        all.extend(names.iter().map(|n| Identifier {
            category: GIT_USER_NAME.to_owned(),
            value: (*n).to_owned(),
        }));
        all
    }

    /// Item 439, accepted side: the git user name inside the address of the project's issue form, in ASCII and
    /// UTF-16LE text and in any letter case, finds nothing.
    #[test]
    fn the_git_user_name_is_accepted_in_the_project_address_only_in_every_encoding() {
        let ids = ids_with_git_names(&["zoelovelace", "zl"]);
        let url = "https://github.com/zoelovelace/Perfy/issues/new?template=hardware-support.yml";
        assert!(found_in(url.as_bytes(), &ids).is_empty());
        assert!(found_in(url.to_ascii_uppercase().as_bytes(), &ids).is_empty());
        assert!(found_in(&utf16le(url), &ids).is_empty());
        assert!(found_in(&utf16le(&url.to_ascii_uppercase()), &ids).is_empty());
        assert!(found_in(b"see github.com/zl/Perfy.", &ids).is_empty());
        // A scrub leaves the accepted address as it is.
        let mut text = url.as_bytes().to_vec();
        assert_eq!(scrub_bytes(&mut text, &ids), 0);
        assert_eq!(text, url.as_bytes());
    }

    /// Item 439, refused side: the same name anywhere else (another host, another repository, no slash, a longer
    /// name, a path, a second occurrence beside an accepted one) is still found, as is every other identifier inside
    /// the accepted address; the output names the category, never a value.
    #[test]
    fn the_git_user_name_is_found_everywhere_else_and_other_identifiers_always() {
        let ids = ids_with_git_names(&["zoelovelace", "zl"]);
        for text in [
            "zoelovelace",
            "author: zoelovelace <x>",
            "https://example.com/zoelovelace/Perfy/issues",
            "https://github.com/zoelovelace/Other/issues",
            "https://github.com/zoelovelace",
            "https://github.com/zoelovelace-fork/Perfy",
            "https://github.com/zoelovelace2/Perfy",
            "https://github.com/ zoelovelace/Perfy",
            "github.com\\zoelovelace\\Perfy",
            "C:\\Users\\zoelovelace\\Perfy",
            "https://gitlab.com/zoelovelace/Perfy",
            "https://github.com/zl/Other",
            "see zl here",
        ] {
            assert_eq!(found_in(text.as_bytes(), &ids), [GIT_USER_NAME], "{text}");
            assert_eq!(found_in(&utf16le(text), &ids), [GIT_USER_NAME], "{text}");
        }
        let both = "https://github.com/zoelovelace/Perfy and again zoelovelace";
        assert_eq!(found_in(both.as_bytes(), &ids), [GIT_USER_NAME]);
        let mut scrubbed = both.as_bytes().to_vec();
        assert_eq!(scrub_bytes(&mut scrubbed, &ids), 1);
        assert_eq!(
            String::from_utf8_lossy(&scrubbed),
            "https://github.com/zoelovelace/Perfy and again XXXXXXXXXXX"
        );
        // The exception is the git user name's alone.
        for text in [
            "https://github.com/AlicePerfy/Perfy",
            "https://github.com/qz7k/Perfy",
            "https://github.com/zoelovelace/Perfy?u=AlicePerfy",
        ] {
            let found = found_in(text.as_bytes(), &ids);
            assert!(
                !found.is_empty() && !found.contains(&GIT_USER_NAME.to_owned()),
                "{text}: {found:?}"
            );
        }
        let files = [crate::index::IndexFile {
            path: "docs/a.md".to_owned(),
            content: b"https://github.com/zoelovelace/Perfy and zoelovelace".to_vec(),
        }];
        let problems = files_problems(&files, &ids);
        assert_eq!(problems, ["docs/a.md contains: git user name"]);
        assert!(problems.iter().all(|p| !p.contains("zoelovelace")));
        let accepted = [crate::index::IndexFile {
            path: "docs/b.md".to_owned(),
            content: b"https://github.com/zoelovelace/Perfy/issues/new".to_vec(),
        }];
        assert!(files_problems(&accepted, &ids).is_empty());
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

    /// A fresh scratch folder, removed when dropped (BC-3079).
    fn scratch(name: &str) -> crate::scratch::Scratch {
        let d = crate::scratch::Scratch::at("leak", name);
        std::fs::create_dir_all(&*d).unwrap();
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
            check_artefacts(std::slice::from_ref(&*dir), &scratch("files-work"), &ids);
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
            check_artefacts(std::slice::from_ref(&*dir), &scratch("files-work3"), &[]);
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

    /// The report `text` in a scratch folder of its own, which the caller keeps until it is done.
    fn report_file(name: &str, text: &str) -> (crate::scratch::Scratch, PathBuf, String) {
        let dir = scratch(name);
        let path = dir.join("r.md");
        std::fs::write(&path, text).unwrap();
        let shown = path.to_string_lossy().into_owned();
        (dir, path, shown)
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
        let (_dir, path, p) = report_file("report", &mixed_report());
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
            let (_dir, path, p) = report_file(name, text);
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
        let (_dir, _, p) = report_file("utf16", "");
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
            let (_dir, path, p) = report_file(&format!("utf16bom{:02x}", bom[0]), "");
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
            let (_dir, path, p) = report_file(name, "");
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
        let (_dir, path, p) = report_file("check", &text);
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
        let (_dir, path, p) = report_file("plain", "user=AlicePerfy jdoe@example.org\n");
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

    /// Invented private terms: a long title, a short executable name and a short name with a digit.
    const TERMS: &str = "# games\n\nZorblax Arena\n  zbx.exe  \n# a headset\nOrb 3\n";

    fn terms() -> Vec<Identifier> {
        let (terms, problems) = parse_private_terms(TERMS);
        assert!(problems.is_empty(), "{problems:?}");
        terms
    }

    /// #194: one term per line, blanks around it ignored, empty and `#` lines skipped, each term in the category
    /// "private term".
    #[test]
    fn private_terms_are_read_one_per_line_without_comments() {
        let terms = terms();
        let values: Vec<&str> = terms.iter().map(|t| t.value.as_str()).collect();
        assert_eq!(values, ["Zorblax Arena", "zbx.exe", "Orb 3"]);
        assert!(terms.iter().all(|t| t.category == PRIVATE_TERM));
    }

    /// A term too short to check is a problem named by its line, never by its value.
    #[test]
    fn a_term_too_short_to_check_is_named_by_its_line() {
        let (terms, problems) = parse_private_terms("Zorblax Arena\nzq\n");
        assert_eq!(terms.len(), 1);
        assert_eq!(
            problems,
            ["line 2 of the private terms file is too short to be checked"]
        );
    }

    /// No terms file means no terms, not an error; a file that is not UTF-8 is an error.
    #[test]
    fn os_an_absent_terms_file_gives_no_terms() {
        let dir = scratch("terms");
        assert!(
            read_private_terms_at(&dir.join("private-terms.txt"))
                .unwrap()
                .is_empty()
        );
        let file = dir.join("present.txt");
        std::fs::write(&file, TERMS).unwrap();
        assert_eq!(read_private_terms_at(&file).unwrap().len(), 3);
        let bad = dir.join("bad.txt");
        std::fs::write(&bad, [0xFF, 0xFE, 0x41, 0x00]).unwrap();
        assert_eq!(
            read_private_terms_at(&bad).err().as_deref(),
            Some("the private terms file is not UTF-8 text")
        );
    }

    /// Terms match case-insensitively in ASCII and UTF-16LE text, anywhere when long.
    #[test]
    fn private_terms_match_case_insensitively() {
        let terms = terms();
        assert_eq!(
            found_in(b"played ZORBLAX ARENA tonight", &terms),
            [PRIVATE_TERM]
        );
        assert_eq!(found_in(&utf16le("image Zbx.Exe"), &terms), [PRIVATE_TERM]);
        assert_eq!(found_in(b"zorblax arenas", &terms), [PRIVATE_TERM]);
        assert!(found_in(b"nothing personal here", &terms).is_empty());
    }

    /// Terms shorter than [`TERM_TOKEN_LEN`] match only as whole tokens.
    #[test]
    fn short_private_terms_match_only_as_whole_tokens() {
        let terms = terms();
        assert_eq!(found_in(b"an Orb 3 headset", &terms), [PRIVATE_TERM]);
        assert_eq!(found_in(b"(zbx.exe)", &terms), [PRIVATE_TERM]);
        assert!(found_in(b"absorb 3 times; azbx.exe; zbx.exe2", &terms).is_empty());
    }

    /// A file holding a term in its path or content is named with the category; the term itself never appears in
    /// the output.
    #[test]
    fn a_private_term_never_appears_in_the_output() {
        let mut ids = ids();
        ids.extend(terms());
        let files = [crate::index::IndexFile {
            path: "docs/zorblax arena-notes.md".to_owned(),
            content: b"ran zbx.exe and Orb 3".to_vec(),
        }];
        let out = files_problems(&files, &ids);
        assert_eq!(
            out,
            [
                "docs/XXXXXXXXXXXXX-notes.md: the path contains: private term",
                "docs/XXXXXXXXXXXXX-notes.md contains: private term",
            ]
        );
        let text = out.join("\n").to_ascii_lowercase();
        for t in terms() {
            assert!(!text.contains(&t.value.to_ascii_lowercase()));
        }
    }

    /// #194: a commit message is checked for identifiers and private terms, named by category only.
    #[test]
    fn a_commit_message_is_checked_for_identifiers_and_terms() {
        let mut ids = ids();
        ids.extend(terms());
        assert!(message_problems(b"194 Fix the gate\n\nBody text.\n", &ids).is_empty());
        assert_eq!(
            message_problems(
                b"Fix X\n\nSeen while zbx.exe ran on qz7k.\n# Zorblax Arena\n",
                &ids
            ),
            ["the commit message contains: computer name, private term"]
        );
        assert_eq!(
            message_problems(b"text", &[]),
            ["no machine identifier to check the message against"]
        );
    }

    /// Invented document terms (a long part name and a short one) beside a plain term.
    const DOC_TERMS: &str = "# parts\ndoc: Vexmorn Q9000\n  doc:qx-7  \nZorblax Arena\n";

    fn with_doc_terms() -> Vec<Identifier> {
        let (terms, problems) = parse_private_terms(DOC_TERMS);
        assert!(problems.is_empty(), "{problems:?}");
        let mut ids = ids();
        ids.extend(terms);
        ids
    }

    /// Item 415: a `doc:` line holds a document term, without the prefix and the blanks after it; a plain line holds
    /// a plain term; a document term too short to check is named by its line.
    #[test]
    fn a_doc_line_holds_a_document_term() {
        let (terms, _) = parse_private_terms(DOC_TERMS);
        let read: Vec<(&str, &str)> = terms
            .iter()
            .map(|t| (t.category.as_str(), t.value.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                (PRIVATE_DOC_TERM, "Vexmorn Q9000"),
                (PRIVATE_DOC_TERM, "qx-7"),
                (PRIVATE_TERM, "Zorblax Arena")
            ]
        );
        assert_eq!(
            parse_private_terms("doc:\ndoc: zq\n").1,
            [
                "line 1 of the private terms file is too short to be checked",
                "line 2 of the private terms file is too short to be checked"
            ]
        );
    }

    /// Item 415: a document term is found in the path and the content of a document, committed or not staged yet,
    /// and never in code, test data or goldens; a plain term is found in every file, as before; a short document
    /// term matches only as a whole token.
    #[test]
    fn a_document_term_is_found_in_documents_only() {
        let file = |path: &str, content: &[u8]| crate::index::IndexFile {
            path: path.to_owned(),
            content: content.to_vec(),
        };
        let part = b"measured on a Vexmorn Q9000";
        let files = [
            file("docs/design/a.md", part),
            file("crates/x/src/a.rs", part),
            file("crates/x/tests/golden/b.md", part),
            file("crates/x/tests/fixtures/c.txt", part),
            file("docs/c.md (working tree)", b"its qx-7 board"),
            file("docs/d.md", b"aqx-7b and qx-77"),
            file("crates/x/src/e.rs", b"// played Zorblax Arena"),
            file("docs/vexmorn q9000.md", b"clean"),
            file("crates/x/src/Vexmorn Q9000.rs", b"clean"),
        ];
        assert_eq!(
            files_problems(&files, &with_doc_terms()),
            [
                "docs/design/a.md contains: private document term",
                "docs/c.md (working tree) contains: private document term",
                "crates/x/src/e.rs contains: private term",
                "docs/XXXXXXXXXXXXX.md: the path contains: private document term",
            ]
        );
    }

    /// Item 415: a commit message is checked for document terms too.
    #[test]
    fn a_commit_message_is_checked_for_document_terms() {
        assert_eq!(
            message_problems(
                b"415 Fix the probe\n\nSeen on the Vexmorn Q9000.\n",
                &with_doc_terms()
            ),
            ["the commit message contains: private document term"]
        );
    }

    /// Item 415: document terms do not apply to build artefacts, which are code; plain terms do.
    #[test]
    fn document_terms_do_not_apply_to_artefacts() {
        let dir = scratch("docterms");
        std::fs::write(dir.join("a.md"), b"built for the Vexmorn Q9000").unwrap();
        std::fs::write(dir.join("b.bin"), b"Zorblax Arena").unwrap();
        let (problems, checked) = check_artefacts(
            std::slice::from_ref(&*dir),
            &scratch("docterms-work"),
            &with_doc_terms(),
        );
        let root = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(problems, [format!("{root}\\b.bin contains: private term")]);
        assert_eq!(checked.files, 2);
    }

    /// Item 415: documents are Markdown and text files outside test data and goldens, a text file below `src` is
    /// data that code reads, and a README is a document wherever it lies.
    #[test]
    fn documents_are_markdown_and_text_files_outside_test_data() {
        for (path, document) in [
            ("README.md", true),
            ("docs/design/sensors.md", true),
            ("docs/dev/PROGRESS.md (working tree)", true),
            ("CHANGELOG.MD", true),
            ("assets/fonts/Inter-LICENSE.txt", true),
            ("crates/perfy/src/ui/learn/lessons/m0/l0_1.md", true),
            ("tests/fixtures/traces/README.md", true),
            ("crates/perfy/tests/golden/hwreport-documents.md", false),
            ("crates/perfy-analyze/tests/fixtures/advice/a.txt", false),
            (
                "scripts/dev/facts/gigabyte-assisted/test/fixtures/x.md",
                false,
            ),
            ("installer/expected/tables.txt", false),
            ("xtask/src/hwinfo_map.txt", false),
            ("xtask/src/leak.rs", false),
            ("crates/perfy-analyze/data/boards.tsv", false),
            ("docs/hardware/m4a-adl-dump.json", false),
            ("docs/md", false),
        ] {
            assert_eq!(is_document(path), document, "{path}");
        }
    }

    /// The matching before #213 GATE-SPEED, kept as the reference: every pattern tried at every offset.
    fn reference_found_in(content: &[u8], ids: &[Identifier]) -> Vec<String> {
        let folded = content.to_ascii_lowercase();
        let mut found: Vec<String> = Vec::new();
        for p in patterns(ids) {
            let haystack = if p.folded { &folded[..] } else { content };
            let n = p.needle.len();
            let w = p.token_unit();
            let hit = n > 0
                && n <= haystack.len()
                && (0..=haystack.len() - n).any(|at| {
                    haystack[at..at + n] == p.needle[..]
                        && (w == 0
                            || ((at < w || !alnum_unit(haystack, at - w, w))
                                && !alnum_unit(haystack, at + n, w)))
                });
            if hit && !found.iter().any(|c| c == p.category) {
                found.push(p.category.to_owned());
            }
        }
        found
    }

    /// A small deterministic generator (xorshift64*), so that a failing case replays.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn identifier(category: &str, value: &str) -> Identifier {
        Identifier {
            category: category.to_owned(),
            value: value.to_owned(),
        }
    }

    fn mixed_ids() -> Vec<Identifier> {
        let mut all = ids();
        all.extend(terms());
        all.push(identifier("disk serial number", "A1B2C3D4E5"));
        all.push(identifier("device instance ID", "6&1A2B3C4&0&00000009"));
        all.push(identifier(PRIVATE_TERM, "Qx9"));
        all
    }

    /// A haystack of pieces of the identifiers' spellings in random case, cut short or whole, in ASCII or UTF-16LE,
    /// between letters, digits, separators, NUL bytes and random bytes.
    fn haystack(rng: &mut Rng, ids: &[Identifier]) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..rng.below(12) {
            match rng.below(6) {
                0 => out.push(rng.next() as u8),
                1 => out.push(b"aZ09 _-\\:{}%\0."[rng.below(14)]),
                _ => {
                    let id = &ids[rng.below(ids.len())];
                    let spelled = spellings(id);
                    let text = &spelled[rng.below(spelled.len())];
                    let cut = if rng.below(4) == 0 {
                        rng.below(text.len() + 1)
                    } else {
                        text.len()
                    };
                    let piece: String = text[..cut]
                        .chars()
                        .map(|c| {
                            if rng.below(2) == 0 {
                                c.to_ascii_uppercase()
                            } else {
                                c.to_ascii_lowercase()
                            }
                        })
                        .collect();
                    match rng.below(4) {
                        0 => out.extend(utf16le(&piece)),
                        1 => out.extend(hex_bytes(&id.value).unwrap_or_default()),
                        _ => out.extend(piece.bytes()),
                    }
                }
            }
        }
        out
    }

    /// #213 GATE-SPEED: the one-pass matcher finds exactly what trying every pattern at every offset finds, in the
    /// same order, on 20 000 generated contents (whole and cut identifiers, every spelling, both encodings, token
    /// boundaries, short private terms).
    #[test]
    fn the_one_pass_matcher_finds_exactly_what_the_reference_finds() {
        let ids = mixed_ids();
        let matcher = Matcher::new(&ids);
        let mut rng = Rng(0x5eed_0213);
        let (mut with, mut without) = (0, 0);
        for case in 0..20_000 {
            let content = haystack(&mut rng, &ids);
            let expected = reference_found_in(&content, &ids);
            assert_eq!(
                matcher.found_in(&content),
                expected,
                "case {case}: {content:?}"
            );
            if expected.is_empty() {
                without += 1;
            } else {
                with += 1;
            }
        }
        assert!(
            with > 5_000 && without > 1_000,
            "{with} with, {without} without"
        );
    }

    #[test]
    fn the_file_scan_reports_files_in_index_order_whatever_the_threads() {
        let ids = ids();
        let files: Vec<crate::index::IndexFile> = (0..200)
            .map(|i| crate::index::IndexFile {
                path: format!("f{i:03}.txt"),
                content: if i % 7 == 0 {
                    b"host QZ7K".to_vec()
                } else {
                    b"clean".to_vec()
                },
            })
            .collect();
        let expected: Vec<String> = (0..200)
            .filter(|i| i % 7 == 0)
            .map(|i| format!("f{i:03}.txt contains: computer name"))
            .collect();
        assert_eq!(files_problems(&files, &ids), expected);
    }
}
