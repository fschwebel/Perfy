//! Redaction of reports and exports (advisor.md §8, report-style.md §7): on by default, `--no-redact` turns it off.
//!
//! Replaced, each by a placeholder naming its class: user-profile paths (`%USERPROFILE%`, through
//! `perfy_model::sanitize::Redaction`), e-mail addresses (`<email>`, which covers the git author e-mail),
//! security identifiers `S-1-...` (`<sid>`), UUIDs and GUIDs (`<uuid>`), MAC addresses (`<mac>`), and the Windows
//! user name and computer name as whole words (`<user-name>`, `<computer-name>`), and the values of interface-alias
//! change events and inventory facts (`net.N.alias`, the user's free text: `<interface-alias>`, CR-R10-F01; the
//! hardware report and its copied lines, HR-1). The collector reads no SMBIOS UUID, no SMBIOS, EDID or battery
//! serial number and no asset tag, so none reaches the client. It does read each disk's serial number, which it
//! keeps in the disk's entity key (`disk/<model>/<serial>`), and it sends the full entity keys of the catalogue to
//! clients, disk serials, GPU PnP instance ids and interface GUIDs included. There is no serial-number class here:
//! the export and the hardware report leave those keys out by construction (`export::entity_text`: a disk by model,
//! a GPU by vendor and device id, an interface by position), and only a UUID-shaped serial would be caught. Process
//! image names are kept (decision). The scanners are plain byte loops (no regular expression crate).

use perfy_model::sanitize::Redaction;
use std::path::Path;

/// What a report or export removes.
#[derive(Debug, Clone)]
pub struct Redactor {
    paths: Redaction,
    /// Whole-word names and their placeholders (at least 3 characters each).
    names: Vec<(String, &'static str)>,
}

/// The classes the header lists.
pub const CLASSES: &str = "user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC \
     addresses, interface aliases";

/// The placeholder of an interface alias.
pub const ALIAS: &str = "<interface-alias>";

impl Redactor {
    /// The user and computer names of this session (`USERNAME`, `COMPUTERNAME`) and its profile folder.
    pub fn from_env() -> Redactor {
        let var = |n: &str| std::env::var(n).ok();
        Redactor {
            paths: Redaction::from_env(None),
            names: names(var("USERNAME").as_deref(), var("COMPUTERNAME").as_deref()),
        }
    }

    /// For tests: explicit names and profile folders.
    pub fn new(user: Option<&str>, computer: Option<&str>, profiles: &[&Path]) -> Redactor {
        Redactor {
            paths: Redaction::new(None, profiles),
            names: names(user, computer),
        }
    }

    /// `text` with every identifier class replaced.
    pub fn apply(&self, text: &str) -> String {
        let s = self.paths.apply(text).into_owned();
        let s = replace_tokens(&s, email_len, "<email>");
        let s = replace_tokens(&s, sid_len, "<sid>");
        let s = replace_tokens(&s, uuid_len, "<uuid>");
        let s = replace_tokens(&s, mac_len, "<mac>");
        self.names
            .iter()
            .fold(s, |acc, (name, mark)| replace_word(&acc, name, mark))
    }

    /// An inventory change event (`key: old -> new`) with every identifier class replaced; the values of an alias
    /// key (`net.N.alias`, any key ending in `.alias`) are free text the user typed and become [`ALIAS`] whatever
    /// they hold (CR-R10-F01); `(absent)` is kept.
    pub fn change_event(&self, text: &str) -> String {
        self.apply(&without_alias_values(text))
    }

    /// An inventory value of `key` (the hardware report, `perfy report --hardware`): the value of an alias key
    /// (`net.N.alias`, any key ending in `.alias`) becomes [`ALIAS`] whatever it holds, as in
    /// [`Redactor::change_event`]; any other value has every identifier class replaced.
    pub fn inventory_value(&self, key: &str, value: &str) -> String {
        if key.ends_with(".alias") {
            ALIAS.to_owned()
        } else {
            self.apply(value)
        }
    }
}

/// `key: old -> new` with both values of an alias key replaced by [`ALIAS`]; other text unchanged. The values are
/// free text (they may contain ` -> `), so only `(absent)` at either end is recognised.
fn without_alias_values(text: &str) -> String {
    let Some((key, rest)) = text.split_once(": ") else {
        return text.to_owned();
    };
    let is_key = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_');
    if !is_key || !key.ends_with(".alias") {
        return text.to_owned();
    }
    const ABSENT: &str = "(absent)";
    let old = if rest.starts_with("(absent) -> ") {
        ABSENT
    } else {
        ALIAS
    };
    let new = if rest.ends_with(" -> (absent)") && rest != "(absent) -> (absent)" {
        ABSENT
    } else {
        ALIAS
    };
    format!("{key}: {old} -> {new}")
}

fn names(user: Option<&str>, computer: Option<&str>) -> Vec<(String, &'static str)> {
    [(user, "<user-name>"), (computer, "<computer-name>")]
        .into_iter()
        .filter_map(|(n, mark)| {
            let n = n?.trim();
            (n.chars().count() >= 3).then(|| (n.to_owned(), mark))
        })
        .collect()
}

/// A character that continues a name or token: an ASCII letter or digit. `_` and every non-ASCII character end
/// one, so an identifier next to them is still replaced (`DESKTOP-K3J5L8M_backup`, `S-1-5-21-...-1001_Classes`,
/// `<<S-1-5-21-...>>` in guillemets), as `cargo xtask scrub` does (N4-TLS-07, N4-TLS-08, BC-19).
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// `text` with every whole-word, ASCII-case-insensitive occurrence of `name` replaced by `mark`.
fn replace_word(text: &str, name: &str, mark: &str) -> String {
    let (hay, needle) = (text.to_ascii_lowercase(), name.to_ascii_lowercase());
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        let rest = hay.get(i..).unwrap_or_default();
        let before_ok = i == 0 || bytes.get(i - 1).is_none_or(|b| !is_word(*b));
        if before_ok && rest.starts_with(&needle) {
            let end = i + needle.len();
            let after_ok = bytes.get(end).is_none_or(|b| !is_word(*b));
            if after_ok && text.is_char_boundary(end) {
                out.push_str(mark);
                i = end;
                continue;
            }
        }
        let c = text.get(i..).and_then(|r| r.chars().next()).unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Replaces every token that `len_at` recognises (the length of a match starting at a byte offset that begins a
/// word) with `mark`.
fn replace_tokens(text: &str, len_at: fn(&[u8], usize) -> usize, mark: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let starts_word = i == 0 || bytes.get(i - 1).is_none_or(|b| !is_word(*b) && *b != b'-');
        let n = if starts_word { len_at(bytes, i) } else { 0 };
        if n > 0 && text.is_char_boundary(i + n) {
            out.push_str(mark);
            i += n;
            continue;
        }
        let c = text.get(i..).and_then(|r| r.chars().next()).unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

fn run(bytes: &[u8], at: usize, pred: impl Fn(u8) -> bool) -> usize {
    bytes
        .get(at..)
        .map_or(0, |r| r.iter().take_while(|b| pred(**b)).count())
}

/// An e-mail address: local part, `@`, a domain with a dot and a letter-only top-level label of 2 or more.
fn email_len(b: &[u8], at: usize) -> usize {
    // The local part takes whole non-ASCII characters (their UTF-8 bytes are all 0x80 or above), so that
    // `j\u{e9}r\u{f4}me.dupont@example.org` is replaced whole, not from its last ASCII run.
    let local = run(b, at, |c| {
        c.is_ascii_alphanumeric() || b"._%+-".contains(&c) || c >= 0x80
    });
    if local == 0 || b.get(at + local) != Some(&b'@') {
        return 0;
    }
    let start = at + local + 1;
    let domain = run(b, start, |c| {
        c.is_ascii_alphanumeric() || c == b'.' || c == b'-'
    });
    let d = b.get(start..start + domain).unwrap_or_default();
    let d = d.strip_suffix(b".").unwrap_or(d);
    let tld = d.rsplit(|c| *c == b'.').next().unwrap_or_default();
    if d.contains(&b'.') && tld.len() >= 2 && tld.iter().all(u8::is_ascii_alphabetic) {
        local + 1 + d.len()
    } else {
        0
    }
}

/// A SID: `S-1-` then at least two more `-<digits>` sub-authorities (`S-1-5-18` is a well-known SID and kept;
/// account SIDs `S-1-5-21-...` are replaced).
fn sid_len(b: &[u8], at: usize) -> usize {
    if !b
        .get(at..)
        .is_some_and(|r| r.starts_with(b"S-1-") || r.starts_with(b"s-1-"))
    {
        return 0;
    }
    let mut i = at + 4;
    let mut parts = 0;
    loop {
        let digits = run(b, i, |c| c.is_ascii_digit());
        if digits == 0 {
            break;
        }
        parts += 1;
        i += digits;
        if b.get(i) == Some(&b'-') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
        } else {
            break;
        }
    }
    let ends = b.get(i).is_none_or(|c| !is_word(*c));
    if parts >= 4 && ends { i - at } else { 0 }
}

/// A UUID or GUID: 8-4-4-4-12 hexadecimal digits, optionally in braces.
fn uuid_len(b: &[u8], at: usize) -> usize {
    let brace = b.get(at) == Some(&b'{');
    let mut i = at + usize::from(brace);
    for (n, len) in [8usize, 4, 4, 4, 12].into_iter().enumerate() {
        if run(b, i, |c| c.is_ascii_hexdigit()) != len {
            return 0;
        }
        i += len;
        if n < 4 {
            if b.get(i) != Some(&b'-') {
                return 0;
            }
            i += 1;
        }
    }
    if brace {
        if b.get(i) != Some(&b'}') {
            return 0;
        }
        i += 1;
    }
    if b.get(i).is_some_and(|c| c.is_ascii_hexdigit()) {
        return 0;
    }
    i - at
}

/// A MAC address: six pairs of hexadecimal digits separated by one kind of `:` or `-`.
fn mac_len(b: &[u8], at: usize) -> usize {
    let sep = match b.get(at + 2) {
        Some(c @ (b':' | b'-')) => *c,
        _ => return 0,
    };
    let mut i = at;
    for n in 0..6 {
        if run(b, i, |c| c.is_ascii_hexdigit()) < 2 || b.get(i..i + 2).is_none() {
            return 0;
        }
        i += 2;
        if n < 5 {
            if b.get(i) != Some(&sep) {
                return 0;
            }
            i += 1;
        }
    }
    // More hexadecimal digits, or the separator and a seventh pair (an EUI-64 or a longer run), make it no MAC. The
    // separator alone after the sixth pair is the text's own punctuation (`00:1A:2B:3C:4D:5E: Temperature`, R431-F04).
    let more = b.get(i).is_some_and(|c| c.is_ascii_hexdigit())
        || (b.get(i) == Some(&sep) && b.get(i + 1).is_some_and(|c| c.is_ascii_hexdigit()));
    if more {
        return 0;
    }
    i - at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Redactor {
        Redactor::new(
            Some("Jdoe"),
            Some("DESKTOP-ABC123"),
            &[Path::new(r"C:\Users\Jdoe")],
        )
    }

    /// A MAC address is replaced wherever it stands in a text: alone, first, in the middle, last, and before the
    /// colon that joins a label to another part (`<entity>: <metric>`), with `:` and with `-`.
    #[test]
    fn a_mac_address_is_replaced_at_every_position() {
        for sep in [':', '-'] {
            let mac = ["00", "1A", "2b", "3C", "4d", "5E"].join(&sep.to_string());
            let cases = [
                (mac.clone(), "<mac>".to_owned()),
                (format!("{mac} tail"), "<mac> tail".to_owned()),
                (format!("head {mac}"), "head <mac>".to_owned()),
                (format!("head {mac} tail"), "head <mac> tail".to_owned()),
                (
                    format!("{mac}: Temperature"),
                    "<mac>: Temperature".to_owned(),
                ),
                (
                    format!("Disk {mac}: Temperature"),
                    "Disk <mac>: Temperature".to_owned(),
                ),
                (format!("Disk {mac}:"), "Disk <mac>:".to_owned()),
                (format!("x:{mac}:y"), "x:<mac>:y".to_owned()),
                (format!("({mac})"), "(<mac>)".to_owned()),
                (format!("{mac}, {mac}"), "<mac>, <mac>".to_owned()),
            ];
            for (text, want) in cases {
                assert_eq!(r().apply(&text), want, "{text}");
                assert_eq!(
                    r().inventory_value("net.0.description", &text),
                    want,
                    "{text}"
                );
            }
            // More hexadecimal digits after the sixth pair: not a MAC address.
            let longer = format!("{mac}7");
            assert_eq!(r().apply(&longer), longer);
        }
    }

    #[test]
    fn every_identifier_class_is_replaced_by_its_placeholder() {
        let cases = [
            (r"C:\Users\Jdoe\src\x.rs", r"%USERPROFILE%\src\x.rs"),
            ("author jdoe@example.org wrote", "author <email> wrote"),
            (
                "owner S-1-5-21-1111111111-2222222222-3333333333-1001.",
                "owner <sid>.",
            ),
            ("system S-1-5-18 stays", "system S-1-5-18 stays"),
            ("id {12345678-9abc-def0-1234-56789abcdef0}", "id <uuid>"),
            (
                "uuid 12345678-9ABC-DEF0-1234-56789ABCDEF0 end",
                "uuid <uuid> end",
            ),
            (
                "mac 00:11:22:aa:BB:cc and 00-11-22-33-44-55",
                "mac <mac> and <mac>",
            ),
            (
                "by JDOE on desktop-abc123",
                "by <user-name> on <computer-name>",
            ),
            ("jdoes and xjdoe stay", "jdoes and xjdoe stay"),
            (
                "GPU 1002:7550 at 3840x2160 60.00 Hz",
                "GPU 1002:7550 at 3840x2160 60.00 Hz",
            ),
            (
                "ollama.exe, cl.exe, MsMpEng.exe",
                "ollama.exe, cl.exe, MsMpEng.exe",
            ),
        ];
        let red = r();
        for (raw, want) in cases {
            assert_eq!(red.apply(raw), want, "{raw}");
        }
    }

    /// CR-R10-F01 (BC-247): an interface alias is the user's free text, here a person's name and a place that
    /// match no other class; before the fix the redacted report printed it.
    #[test]
    fn interface_alias_values_are_replaced_in_change_events() {
        let red = r();
        let cases = [
            (
                "net.0.alias: Ethernet -> Marie Curie VPN",
                "net.0.alias: <interface-alias> -> <interface-alias>",
            ),
            (
                "net.1.alias: (absent) -> Bureau de Pierre -> Lyon",
                "net.1.alias: (absent) -> <interface-alias>",
            ),
            (
                "net.2.alias: Wi-Fi chez Jdoe -> (absent)",
                "net.2.alias: <interface-alias> -> (absent)",
            ),
            (
                "gpu.0.name: (absent) -> AMD Radeon RX 7900 XTX",
                "gpu.0.name: (absent) -> AMD Radeon RX 7900 XTX",
            ),
            (
                "pagefile.mode: system managed -> Jdoe",
                "pagefile.mode: system managed -> <user-name>",
            ),
        ];
        for (raw, want) in cases {
            assert_eq!(red.change_event(raw), want, "{raw}");
        }
        assert!(CLASSES.ends_with("interface aliases"));
    }

    /// BC-19 (the redactor part of N4-TLS-07 and N4-TLS-08): `_` and non-ASCII characters end a word, so a SID,
    /// a computer or user name next to them is replaced, and an e-mail address whose local part starts with
    /// non-ASCII letters is replaced whole. Each case failed on the previous rule.
    #[test]
    fn identifiers_next_to_an_underscore_or_a_non_ascii_character_are_replaced() {
        let red = r();
        let cases = [
            (
                "hive S-1-5-21-1111111111-2222222222-3333333333-1001_Classes",
                "hive <sid>_Classes",
            ),
            (
                "\u{ab}S-1-5-21-1111111111-2222222222-3333333333-1001\u{bb}",
                "\u{ab}<sid>\u{bb}",
            ),
            ("copy DESKTOP-ABC123_backup", "copy <computer-name>_backup"),
            ("folder Jdoe_old", "folder <user-name>_old"),
            ("\u{e9}Jdoe\u{e9}", "\u{e9}<user-name>\u{e9}"),
            (
                "from j\u{e9}r\u{f4}me.dupont@example.org today",
                "from <email> today",
            ),
            ("id_{12345678-9abc-def0-1234-56789abcdef0}", "id_<uuid>"),
        ];
        for (raw, want) in cases {
            assert_eq!(red.apply(raw), want, "{raw}");
        }
        // Near misses: an ASCII letter or digit still continues a word.
        for keep in ["xjdoe1", "Jdoe2", "DESKTOP-ABC1234", "S-1-5-21-1-2-3-1001x"] {
            assert_eq!(red.apply(keep), keep, "{keep}");
        }
    }

    #[test]
    fn short_names_are_not_redacted_as_words() {
        let red = Redactor::new(Some("ab"), None, &[]);
        assert_eq!(red.apply("ab cd"), "ab cd");
    }

    #[test]
    fn near_misses_are_kept() {
        let red = r();
        for keep in [
            "S-1-5",
            "S-1-5-32-544",
            "12345678-9abc-def0-1234-56789abcdef",
            "00:11:22:33:44",
            "a@b",
            "x@localhost",
            "2026-10-04T12:00:00Z",
        ] {
            assert_eq!(red.apply(keep), keep, "{keep}");
        }
    }
}
