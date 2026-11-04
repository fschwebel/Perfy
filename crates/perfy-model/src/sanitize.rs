//! Display-safe, bounded text for everything that crosses a trust boundary or reaches a terminal or a log
//! (architecture.md §4 "Logs", threat-model.md §9.10, BC-16).
//!
//! Strings that other users, programs or devices control (process image names, device and firmware strings,
//! error text from the store or the pipe server, agent strings) go through [`text`] (or [`redacted`]) before they
//! are printed, logged or sent as free text:
//!
//! - Escaped as `\u{..}` (lower-case hexadecimal, as Rust's `escape_debug`): C0 and C1 controls and DEL (CR, LF
//!   and TAB included, so one record stays one line), the line and paragraph separators U+2028 and U+2029, the
//!   bidirectional controls (U+061C, U+200E, U+200F, U+202A-U+202E, U+2066-U+2069), the other format characters
//!   and default-ignorable code points that hide or reorder text (zero-width characters, soft hyphen, word joiner,
//!   byte order mark, interlinear annotations, tag characters, invisible fillers, variation selectors: every
//!   Default_Ignorable_Code_Point), and noncharacters.
//! - Unpaired surrogates cannot occur in a `&str`; UTF-16 input goes through [`text_utf16`], which writes each
//!   unpaired surrogate as `\u{d8..}` instead of silently replacing it, and invalid UTF-8 through [`text_bytes`]
//!   (`\x{..}` per invalid byte).
//! - Bounded: the result never exceeds the byte budget given by the caller; an escape is never split, and a
//!   shortened result ends with `…` (U+2026, counted in the budget).
//! - The backslash itself is kept, so Windows paths stay readable: a literal `\u{1b}` in the input therefore reads
//!   like an escape, but it is harmless text.
//!
//! [`Redaction`] replaces paths before escaping (logs redact user paths, TM-68): the data directory becomes
//! `<data>`, user-profile folders (`<drive>:\Users\<name>`, the profile of this process and any profile given)
//! become `%USERPROFILE%`, also under an NT device root (`\Device\HarddiskVolume3\Users\<name>`), a UNC share
//! (`\\host\C$\Users\<name>`) and the long UNC, MUP and volume forms (`\\?\UNC\`, `\??\UNC\`, `\Device\Mup\`,
//! `\\?\Volume{<GUID>}\`). Matching ignores case and treats `\` and `/` alike, as Windows does. A folder name runs
//! through an apostrophe that a name character follows (`O'Brien`), as in the report scrub (BC-19); a host, share or
//! volume name of a root also through apostrophes before its separator (`share'\`, N4-W2P-04). Two apostrophes, or
//! an apostrophe before a space, end a profile folder's name in both scanners (whether they should continue it is
//! open with SG2-B1-F06). A given profile that only starts a `\Users\<name>` folder's name is redacted with the
//! whole name.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use std::borrow::Cow;
use std::path::Path;

/// Byte budget of a name (process image, device, source): `MAX_PATH`.
pub const MAX_NAME: usize = 260;
/// Byte budget of a free-text detail (status or error detail); equals the wire's detail cap.
pub const MAX_DETAIL: usize = 256;
/// Byte budget of one log field or message.
pub const MAX_LOG_FIELD: usize = 1024;
/// Byte budget of one line written to a terminal.
pub const MAX_LINE: usize = 4096;
/// Marker that ends a shortened text.
pub const ELLIPSIS: char = '\u{2026}';
/// What the data directory becomes in redacted text.
pub const DATA_DIR_MARK: &str = "<data>";
/// What a user-profile folder becomes in redacted text.
pub const PROFILE_MARK: &str = "%USERPROFILE%";

/// Whether `c` is written as an escape: controls, separators, bidirectional and other format characters,
/// default-ignorable code points and noncharacters.
pub fn needs_escape(c: char) -> bool {
    let u = u32::from(c);
    c.is_control()
        || matches!(
            u,
            0x00AD
                | 0x034F
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x115F..=0x1160
                | 0x17B4..=0x17B5
                | 0x180B..=0x180F
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x206F
                | 0x3164
                | 0xFDD0..=0xFDEF
                // Variation selectors 1-16 (default-ignorable; SG3A-F09). Emoji presentation selectors are escaped
                // too: a run of them is invisible text.
                | 0xFE00..=0xFE0F
                | 0xFEFF
                | 0xFFA0
                | 0xFFF0..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0000..=0xE0FFF
        )
        // Noncharacters U+FFFE and U+FFFF of every plane.
        || u & 0xFFFE == 0xFFFE
}

/// Whether `c` shows a glyph: not white space, not escaped ([`needs_escape`]) and not a character that renders as
/// a blank cell (U+2800 BRAILLE PATTERN BLANK). Texts that must not look empty require one (SG3A-F09).
pub fn is_visible(c: char) -> bool {
    !c.is_whitespace() && !needs_escape(c) && c != '\u{2800}'
}

/// Writes `\u{<hex>}` for a code point (or an unpaired surrogate).
fn escape_into(out: &mut String, unit: u32) {
    use std::fmt::Write as _;
    let _ = write!(out, "\\u{{{unit:x}}}");
}

/// The display-safe form of each character of `raw`.
fn pieces<'a>(raw: &'a str) -> impl Iterator<Item = Cow<'a, str>> + 'a {
    raw.char_indices().map(move |(i, c)| {
        if needs_escape(c) {
            let mut s = String::with_capacity(10);
            escape_into(&mut s, u32::from(c));
            Cow::Owned(s)
        } else {
            let end = i.saturating_add(c.len_utf8());
            Cow::Borrowed(raw.get(i..end).unwrap_or_default())
        }
    })
}

/// Joins `pieces` within `max` bytes: all of them if they fit, otherwise the longest prefix of whole pieces
/// that leaves room for [`ELLIPSIS`], then the ellipsis (when `max` has room for it at all).
fn bounded(pieces: &[Cow<'_, str>], max: usize) -> String {
    let total = pieces.iter().fold(0usize, |n, p| n.saturating_add(p.len()));
    let mut out = String::with_capacity(total.min(max));
    if total <= max {
        pieces.iter().for_each(|p| out.push_str(p));
        return out;
    }
    let room = max.saturating_sub(ELLIPSIS.len_utf8());
    for p in pieces {
        if out.len().saturating_add(p.len()) > room {
            break;
        }
        out.push_str(p);
    }
    if out.len().saturating_add(ELLIPSIS.len_utf8()) <= max {
        out.push(ELLIPSIS);
    }
    out
}

/// `raw` made display-safe and bounded to `max` bytes (see the module documentation).
pub fn text(raw: &str, max: usize) -> String {
    if raw.len() <= max && !raw.chars().any(needs_escape) {
        return raw.to_owned();
    }
    bounded(&pieces(raw).collect::<Vec<_>>(), max)
}

/// UTF-16 text (Windows strings) made display-safe and bounded to `max` bytes: like [`text`], and each unpaired
/// surrogate is written as its `\u{..}` escape.
pub fn text_utf16(units: &[u16], max: usize) -> String {
    let decoded: Vec<Cow<'static, str>> = char::decode_utf16(units.iter().copied())
        .map(|r| match r {
            Ok(c) if !needs_escape(c) => Cow::Owned(c.to_string()),
            Ok(c) => {
                let mut s = String::with_capacity(10);
                escape_into(&mut s, u32::from(c));
                Cow::Owned(s)
            }
            Err(e) => {
                let mut s = String::with_capacity(10);
                escape_into(&mut s, u32::from(e.unpaired_surrogate()));
                Cow::Owned(s)
            }
        })
        .collect();
    bounded(&decoded, max)
}

/// Bytes that should be UTF-8 made display-safe and bounded to `max` bytes: like [`text`], and each byte that is
/// not part of valid UTF-8 is written as `\x{..}`.
pub fn text_bytes(raw: &[u8], max: usize) -> String {
    let mut parts: Vec<Cow<'_, str>> = Vec::new();
    for chunk in raw.utf8_chunks() {
        parts.extend(pieces(chunk.valid()));
        for b in chunk.invalid() {
            parts.push(Cow::Owned(format!("\\x{{{b:02x}}}")));
        }
    }
    bounded(&parts, max)
}

/// Folders replaced in redacted text: the data directory and user-profile folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Redaction {
    /// The data directory, without a trailing separator.
    data_dir: Option<Vec<char>>,
    /// Profile folders, longest first, without a trailing separator.
    profiles: Vec<Vec<char>>,
}

/// Path text without a verbatim prefix (`\\?\`) or trailing separators, as chars.
fn path_chars(path: &str) -> Option<Vec<char>> {
    let p = path.strip_prefix(r"\\?\").unwrap_or(path);
    let p = p.trim_end_matches(['\\', '/']);
    // A drive root or an empty path would redact everything below it: refused.
    if p.chars().count() < 4 {
        return None;
    }
    Some(p.chars().collect())
}

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

/// Characters equal for a Windows path: separators alike, letters without case (simple case folding).
fn same(a: char, b: char) -> bool {
    a == b
        || (is_separator(a) && is_separator(b))
        || (a.is_alphabetic() && b.is_alphabetic() && a.to_lowercase().eq(b.to_lowercase()))
}

/// Whether `c`, after a matched folder name, continues that name (so the match is a different folder).
fn continues_name(c: char) -> bool {
    !(is_separator(c) || c.is_whitespace() || "\"'`<>|:;,()[]{}*?".contains(c) || needs_escape(c))
}

/// Whether a folder name that reaches `text[i]` continues there: a name character ([`continues_name`]), or an
/// apostrophe followed by one (`O'Brien`, N4-TLS-05: the report scrub's rule, BC-19). An apostrophe before
/// anything else (a separator, a space, a quote, the end) ends the name, as a closing quote does.
fn name_continues_at(text: &[char], i: usize) -> bool {
    match text.get(i) {
        Some('\'') => i
            .checked_add(1)
            .and_then(|next| text.get(next))
            .is_some_and(|&c| continues_name(c)),
        Some(&c) => continues_name(c),
        None => false,
    }
}

/// Length in chars of `needle` at `text[at..]` if it matches. With `boundary`, the match must also end the folder
/// name (`D:\data` does not match in `D:\data2`); profiles match without it, because a longer name that starts
/// with the user's name would still show that name.
fn match_at(text: &[char], at: usize, needle: &[char], boundary: bool) -> Option<usize> {
    let end = at.checked_add(needle.len())?;
    let window = text.get(at..end)?;
    if !window.iter().zip(needle).all(|(&a, &b)| same(a, b)) {
        return None;
    }
    match text.get(end) {
        Some(&c) if boundary && continues_name(c) => None,
        _ => Some(needle.len()),
    }
}

/// Most spaces a folder name may contain when it is continued past a space.
const MAX_NAME_SPACES: usize = 3;

/// Where a folder name that starts at `text[start]` ends when it may contain spaces (SG2 B1-F06): the name runs
/// through spaces (at most [`MAX_NAME_SPACES`]) only when the run ends at a separator (`C:\Users\a b\x`) or at the
/// quote that opened the path (`'C:\Users\a b'`). Otherwise `None`: an unquoted name that ends the text or is
/// followed by other words cannot be told apart from the message around it. An apostrophe inside a word belongs to
/// the name ([`name_continues_at`]).
fn spaced_name_end(text: &[char], start: usize, quote: Option<char>) -> Option<usize> {
    let mut end = start;
    let mut spaces = 0usize;
    while let Some(&c) = text.get(end) {
        if c == ' ' {
            spaces = spaces.checked_add(1)?;
            if spaces > MAX_NAME_SPACES {
                return None;
            }
        } else if !name_continues_at(text, end) {
            let closes = is_separator(c) || quote == Some(c);
            return (spaces > 0 && closes).then_some(end);
        }
        end = end.checked_add(1)?;
    }
    None
}

/// Whether `text[at..]` starts with `prefix` (path comparison); the index after it.
fn prefix_at(text: &[char], at: usize, prefix: &str) -> Option<usize> {
    let mut i = at;
    for p in prefix.chars() {
        if !same(*text.get(i)?, p) {
            return None;
        }
        i = i.checked_add(1)?;
    }
    Some(i)
}

/// The index after one non-empty folder name at `text[at..]`: a host, share or volume name of a root (no separator,
/// no space). An apostrophe inside it belongs to it (a share named `it's`), and so does a run of apostrophes that a
/// name character or a separator follows (`it''s`, `share'\`): such a name is read up to its separator, so the root
/// and the profile path under it are still found (N4-W2P-04; the report scrub reads it the same way, BC-19).
fn component_end(text: &[char], at: usize) -> Option<usize> {
    let mut end = at;
    loop {
        if name_continues_at(text, end) {
            end = end.checked_add(1)?;
            continue;
        }
        let mut run = end;
        while text.get(run) == Some(&'\'') {
            run = run.checked_add(1)?;
        }
        match text.get(run) {
            Some(&c) if run > end && (continues_name(c) || is_separator(c)) => end = run,
            _ => break,
        }
    }
    (end > at).then_some(end)
}

/// The index after `<host>\<share>\` at `text[at..]`.
fn share_root(text: &[char], at: usize) -> Option<usize> {
    let share = prefix_at(text, component_end(text, at)?, r"\")?;
    prefix_at(text, component_end(text, share)?, r"\")
}

/// The index after `<GUID>}\` at `text[at..]` (the rest of a `Volume{<GUID>}\` root): hex digits and dashes.
fn volume_root(text: &[char], at: usize) -> Option<usize> {
    let mut end = at;
    while text
        .get(end)
        .is_some_and(|c| c.is_ascii_hexdigit() || *c == '-')
    {
        end = end.checked_add(1)?;
    }
    if end == at {
        return None;
    }
    prefix_at(text, end, r"}\")
}

/// The index after a redirector component `;<letter>:<session>\` at `text[at..]` (as in `\Device\Mup\;Z:0..0\`).
fn redirector_end(text: &[char], at: usize) -> Option<usize> {
    if text.get(at) != Some(&';') {
        return None;
    }
    let mut end = at.checked_add(1)?;
    while text
        .get(end)
        .is_some_and(|&c| !is_separator(c) && !c.is_whitespace())
    {
        end = end.checked_add(1)?;
    }
    prefix_at(text, end, r"\")
}

/// Where the `Users` folder of a rooted path at `text[at..]` starts: after `<drive>:\`, after an NT device root
/// `\Device\<volume>\` (the form of `NtQuerySystemInformation` and kernel paths, SG3A-F04), after a UNC root
/// `\\<host>\<share>\` (an administrative share such as `C$`), and after the long forms of a UNC or volume root
/// (SG3AR-F04): `\\?\UNC\<host>\<share>\`, `\??\UNC\<host>\<share>\`, `\Device\Mup\[;<redirector>\]<host>\<share>\`
/// and `\\?\Volume{<GUID>}\` or `\??\Volume{<GUID>}\`. `\??\C:\` and `\\?\C:\` match at the drive letter.
fn users_root_at(text: &[char], at: usize) -> Option<usize> {
    let c = *text.get(at)?;
    if c.is_ascii_alphabetic() {
        return prefix_at(text, at.checked_add(1)?, r":\");
    }
    for long in [r"\\?\", r"\??\"] {
        if let Some(rest) = prefix_at(text, at, long) {
            if let Some(host) = prefix_at(text, rest, r"UNC\") {
                return share_root(text, host);
            }
            if let Some(guid) = prefix_at(text, rest, "Volume{") {
                return volume_root(text, guid);
            }
            // A drive letter or a device follows: matched there.
            return None;
        }
    }
    if let Some(volume) = prefix_at(text, at, r"\Device\") {
        if let Some(mup) = prefix_at(text, volume, r"Mup\") {
            let host = redirector_end(text, mup).unwrap_or(mup);
            return share_root(text, host);
        }
        return prefix_at(text, component_end(text, volume)?, r"\");
    }
    let host = prefix_at(text, at, r"\\")?;
    // `\\.\` roots are followed by a device, matched there.
    if text.get(host) == Some(&'.') {
        return None;
    }
    share_root(text, host)
}

/// The quote that opens a path at `text[at]`, if the character before it is one.
fn opening_quote(text: &[char], at: usize) -> Option<char> {
    at.checked_sub(1)
        .and_then(|before| text.get(before))
        .copied()
        .filter(|c| "'\"`".contains(*c))
}

/// Length in chars of the given profile folder `profile` at `text[at..]`. When the text continues the profile's
/// last folder name (`D:\Profiles\Mary` in `D:\Profiles\Maryann` or `D:\Profiles\Mary'Ann`, a profiles folder
/// outside `\Users\`), the match runs to the end of that name by the rule of [`users_folder_at`], so no part of the
/// longer name is left after the mark (W2PR-F04).
fn given_profile_at(text: &[char], at: usize, profile: &[char]) -> Option<usize> {
    let n = match_at(text, at, profile, false)?;
    let mut end = at.checked_add(n)?;
    let name_start = match profile.iter().rposition(|&c| is_separator(c)) {
        Some(sep) => at.checked_add(sep)?.checked_add(1)?,
        None => at,
    };
    match spaced_name_end(text, name_start, opening_quote(text, at)) {
        Some(spaced) => end = end.max(spaced),
        None => {
            while name_continues_at(text, end) {
                end = end.checked_add(1)?;
            }
        }
    }
    end.checked_sub(at)
}

/// Length in chars of a `<root>\Users\<name>` folder at `text[at..]` ([`users_root_at`]: a drive, an NT device
/// or a UNC share); `Public` and `Default` stay. A name with spaces is taken whole when a separator or the opening
/// quote ends it ([`spaced_name_end`]); a name with an apostrophe inside a word (`O'Brien`) is taken whole in any
/// case ([`name_continues_at`]).
fn users_folder_at(text: &[char], at: usize) -> Option<usize> {
    let root = users_root_at(text, at)?;
    let p_end = prefix_at(text, root, r"Users\")?;
    let end = match spaced_name_end(text, p_end, opening_quote(text, at)) {
        Some(end) => end,
        None => {
            let mut end = p_end;
            while name_continues_at(text, end) {
                end = end.checked_add(1)?;
            }
            end
        }
    };
    let name: String = text.get(p_end..end)?.iter().collect();
    let shared = ["public", "default", "default user", "all users"];
    if name.is_empty() || shared.contains(&name.to_lowercase().as_str()) {
        return None;
    }
    end.checked_sub(at)
}

impl Redaction {
    /// No redaction.
    pub fn none() -> Redaction {
        Redaction::default()
    }

    /// Redacts `data_dir` (as `<data>`) and the given profile folders (as `%USERPROFILE%`), plus every
    /// `<drive>:\Users\<name>` folder.
    pub fn new(data_dir: Option<&Path>, profiles: &[&Path]) -> Redaction {
        let mut profiles: Vec<Vec<char>> = profiles
            .iter()
            .filter_map(|p| path_chars(&p.to_string_lossy()))
            .collect();
        profiles.sort_by_key(|p| std::cmp::Reverse(p.len()));
        profiles.dedup();
        Redaction {
            data_dir: data_dir.and_then(|d| path_chars(&d.to_string_lossy())),
            profiles,
        }
    }

    /// Like [`Redaction::new`] with this process's profile folder (`USERPROFILE`) as the profile.
    pub fn from_env(data_dir: Option<&Path>) -> Redaction {
        let profile = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
        let profiles: Vec<&Path> = profile.as_deref().into_iter().collect();
        Redaction::new(data_dir, &profiles)
    }

    /// `text` with the data directory and the profile folders replaced.
    pub fn apply<'a>(&self, text: &'a str) -> Cow<'a, str> {
        // Fast path: no drive-like colon and no separator, so no absolute path to replace.
        if !text.contains([':', '\\', '/']) && self.data_dir.is_none() && self.profiles.is_empty() {
            return Cow::Borrowed(text);
        }
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut changed = false;
        let mut i = 0usize;
        while let Some(&c) = chars.get(i) {
            let found = self
                .data_dir
                .as_deref()
                .and_then(|d| match_at(&chars, i, d, true))
                .map(|n| (n, DATA_DIR_MARK))
                .or_else(|| {
                    // The longer of a given profile and a `\Users\<name>` folder here: a given profile that only
                    // starts the folder's name (`C:\Users\Mary` in `C:\Users\Mary'Ann`) leaves none of it (N4-W2P-04),
                    // and outside `\Users\` the given profile's match runs to the end of the name it starts (W2PR-F04).
                    let profile = self
                        .profiles
                        .iter()
                        .find_map(|p| given_profile_at(&chars, i, p));
                    profile
                        .max(users_folder_at(&chars, i))
                        .map(|n| (n, PROFILE_MARK))
                });
            match found {
                Some((n, mark)) if n > 0 => {
                    out.push_str(mark);
                    changed = true;
                    i = i.saturating_add(n);
                }
                _ => {
                    out.push(c);
                    i = i.saturating_add(1);
                }
            }
        }
        if changed {
            Cow::Owned(out)
        } else {
            Cow::Borrowed(text)
        }
    }
}

/// `raw` with paths redacted, then made display-safe and bounded to `max` bytes.
pub fn redacted(raw: &str, redaction: &Redaction, max: usize) -> String {
    text(&redaction.apply(raw), max)
}

/// Characters that Markdown (CommonMark and GitHub Flavored Markdown) may interpret inside text: [`markdown`]
/// writes each with a backslash before it (the backslash itself included).
pub const MARKDOWN_SPECIALS: &str = "\\`*_[]()<>!#|~{}&$";

/// Characters that start a block when they open the text (a list item `-`/`+`/`1.`, a rule `---`, a setext
/// underline `===`): [`markdown`] writes a backslash before them there only (SG3A-F10).
pub const MARKDOWN_LEADING: &str = "-+=.";

/// URL and address openings that GitHub Flavored Markdown turns into links on its own, and their defanged forms.
const AUTOLINKS: [(&str, &str); 5] = [
    ("https://", "hxxps://"),
    ("http://", "hxxp://"),
    ("ftp://", "fxp://"),
    ("www.", "www[.]"),
    ("@", "[@]"),
];

/// `raw` defanged: the openings of [`AUTOLINKS`] replaced, ASCII case ignored.
fn defang(raw: &str) -> Cow<'_, str> {
    let lower = raw.to_ascii_lowercase();
    if !AUTOLINKS.iter().any(|(from, _)| lower.contains(from)) {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len().saturating_add(16));
    let mut i = 0usize;
    while let Some(rest) = lower.get(i..) {
        if rest.is_empty() {
            break;
        }
        if let Some((from, to)) = AUTOLINKS.iter().find(|(from, _)| rest.starts_with(from)) {
            out.push_str(to);
            i = i.saturating_add(from.len());
            continue;
        }
        // Lower-casing is ASCII-only, so byte offsets are the same in `raw` and `lower`.
        let Some(c) = raw.get(i..).and_then(|r| r.chars().next()) else {
            break;
        };
        out.push(c);
        i = i.saturating_add(c.len_utf8());
    }
    Cow::Owned(out)
}

/// `raw` made safe as Markdown text and bounded to `max` bytes, for reports built from data (advisor.md §8):
/// first defanged (`hxxp://`, `www[.]`, `[@]`) so that no autolink can form, then escaped as by [`text`]
/// (controls, bidirectional and invisible characters as `\u{..}`), then every character of
/// [`MARKDOWN_SPECIALS`] preceded by a backslash. No link, image, HTML, entity, emphasis, code span, table cell
/// break or heading can come from the data. A shortened result ends with `…`, and no escape is ever split.
pub fn markdown(raw: &str, max: usize) -> String {
    // Leading spaces would make an indented code block or a nested list item (SG3A-F10).
    let defanged = defang(raw.trim_start_matches(' '));
    let mut units: Vec<Cow<'_, str>> = pieces(&defanged)
        .map(|p| {
            if p.chars().any(|c| MARKDOWN_SPECIALS.contains(c)) {
                let mut s = String::with_capacity(p.len().saturating_mul(2));
                for c in p.chars() {
                    if MARKDOWN_SPECIALS.contains(c) {
                        s.push('\\');
                    }
                    s.push(c);
                }
                Cow::Owned(s)
            } else {
                Cow::Owned(p.into_owned())
            }
        })
        .collect();
    // A block construct at the start: `-`, `+` or `=` first, or a list number (up to 9 digits) whose `.` ends the
    // text or comes before a space (`)` is escaped everywhere).
    let digits = units
        .iter()
        .take_while(|u| u.len() == 1 && u.chars().all(|c| c.is_ascii_digit()))
        .count();
    let list_end = units
        .get(digits.saturating_add(1))
        .is_none_or(|u| u.as_ref() == " ");
    if let Some(u) = units.get_mut(digits) {
        let leading = match u.as_ref() {
            "-" | "+" | "=" => digits == 0,
            "." => (1..=9).contains(&digits) && list_end,
            _ => false,
        };
        if leading {
            *u = Cow::Owned(format!("\\{u}"));
        }
    }
    bounded(&units, max)
}

#[cfg(test)]
#[path = "sanitize_tests.rs"]
mod tests;
