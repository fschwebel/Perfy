//! Redaction of identifiers in probe output.
//!
//! The probe never reads serial numbers, UUIDs or MAC addresses on purpose; this pass is the second
//! line of defence for every string written out. It removes: the user, profile-folder, domain and
//! computer names (read from the environment at start, never written), GUID/UUID text, MAC
//! addresses, runs of 16 or more hexadecimal digits, and every SID that is not a well-known,
//! machine-independent SID.

const REDACTED: &str = "<redacted>";
/// Names shorter than this are matched as whole tokens only (as in `xtask leakcheck`).
const TOKEN_LEN: usize = 6;
const MIN_LEN: usize = 3;

pub struct Redactor {
    /// Lower-case ASCII needles.
    needles: Vec<String>,
}

impl Redactor {
    pub fn new(names: &[String]) -> Self {
        let mut needles: Vec<String> = names
            .iter()
            .flat_map(|n| {
                let n = n.trim().to_ascii_lowercase();
                let short = short_name_prefix(&n);
                std::iter::once(n).chain(short)
            })
            .filter(|n| n.len() >= MIN_LEN)
            .collect();
        // Longest first, so that a name containing another is replaced whole.
        needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        needles.dedup();
        Self { needles }
    }

    /// Needles from this process's environment (user, profile folder, domain and computer names) plus
    /// `extra`. In a SYSTEM or service-account run the environment names that account, not the
    /// interactive user, so the staged step passes the user's names explicitly (`--redact`, SG1-F14).
    pub fn from_environment_and(extra: &[String]) -> Self {
        let mut names = extra.to_vec();
        for var in ["USERNAME", "COMPUTERNAME", "USERDOMAIN"] {
            if let Ok(v) = std::env::var(var) {
                names.push(v);
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE")
            && let Some(leaf) = std::path::Path::new(&profile).file_name()
        {
            names.push(leaf.to_string_lossy().into_owned());
        }
        Self::new(&names)
    }

    pub fn apply(&self, s: &str) -> String {
        let mut out = s.to_owned();
        for n in &self.needles {
            out = replace_name(&out, n);
        }
        let out = replace_windows(&out, 36, is_guid);
        let out = replace_windows(&out, 17, is_mac);
        let out = replace_hex_runs(&out);
        replace_sids(&out)
    }
}

/// The 8.3 short-name prefix (`first6~`, lower case) that Windows derives for a long or non-8.3 name:
/// a path such as `C:\Users\LONGUS~1` would otherwise show part of a long user name.
fn short_name_prefix(name: &str) -> Option<String> {
    let plain: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(6)
        .collect();
    let needs_short = name.len() > 8 || name.contains([' ', '.']);
    (needs_short && plain.len() >= MIN_LEN).then(|| format!("{plain}~"))
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}

/// Case-insensitive ASCII replacement; short needles must stand alone (no letter or digit around).
fn replace_name(s: &str, needle: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let (hay, n) = (lower.as_bytes(), needle.as_bytes());
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut copied = 0;
    while i + n.len() <= hay.len() {
        let alone = |at: Option<usize>| at.and_then(|k| hay.get(k)).is_none_or(|&c| !is_word(c));
        let hit = hay.get(i..i + n.len()) == Some(n)
            && (n.len() >= TOKEN_LEN || (alone(i.checked_sub(1)) && alone(Some(i + n.len()))));
        // Matches are ASCII, so these offsets are char boundaries of `s` too.
        if hit && s.is_char_boundary(i) && s.is_char_boundary(i + n.len()) {
            out.push_str(&s[copied..i]);
            out.push_str(REDACTED);
            i += n.len();
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[copied..]);
    out
}

fn is_guid(w: &[u8]) -> bool {
    w.iter().enumerate().all(|(i, &c)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            c == b'-'
        } else {
            c.is_ascii_hexdigit()
        }
    })
}

fn is_mac(w: &[u8]) -> bool {
    let Some(&sep) = w.get(2) else {
        return false;
    };
    (sep == b':' || sep == b'-')
        && w.iter().enumerate().all(|(i, &c)| {
            if i % 3 == 2 {
                c == sep
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// Replaces every ASCII window of `len` bytes accepted by `pred`.
fn replace_windows(s: &str, len: usize, pred: fn(&[u8]) -> bool) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut copied) = (0, 0);
    while i + len <= b.len() {
        if s.is_char_boundary(i)
            && s.is_char_boundary(i + len)
            && b.get(i..i + len).is_some_and(pred)
        {
            out.push_str(&s[copied..i]);
            out.push_str(REDACTED);
            i += len;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[copied..]);
    out
}

fn replace_hex_runs(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        if b.get(i).is_some_and(u8::is_ascii_hexdigit) {
            let start = i;
            while b.get(i).is_some_and(u8::is_ascii_hexdigit) {
                i += 1;
            }
            if i - start >= 16 {
                out.push_str(&s[copied..start]);
                out.push_str(REDACTED);
                copied = i;
            }
        } else {
            i += 1;
        }
    }
    out.push_str(&s[copied..]);
    out
}

/// Keeps well-known, machine-independent SIDs; replaces every other SID by its first two parts
/// (for example `S-1-5-21-<redacted>`).
pub fn redact_sid(sid: &str) -> String {
    let parts: Vec<&str> = sid.split('-').collect();
    let nums: Option<Vec<u64>> = parts.iter().skip(2).map(|p| p.parse().ok()).collect();
    let (Some(nums), true) = (
        nums,
        parts.len() >= 3 && parts.first() == Some(&"S") && parts.get(1) == Some(&"1"),
    ) else {
        return REDACTED.to_owned();
    };
    let keep = match nums.as_slice() {
        // Null, World, Local, Creator authorities and mandatory labels.
        [0 | 1 | 2 | 3 | 16, ..] if nums.len() <= 2 => true,
        // NT authority: single sub-authority (SYSTEM, LOCAL SERVICE, Authenticated Users, ...).
        [5, _] => true,
        // BUILTIN groups, authentication packages, all services.
        [5, 32, _] | [5, 64, _] | [5, 80, 0] => true,
        // Capability and package SIDs with one or two sub-authorities (ALL APPLICATION PACKAGES).
        [15, _, _] => true,
        _ => false,
    };
    if keep {
        sid.to_owned()
    } else {
        format!(
            "S-1-{}-{}-{REDACTED}",
            nums.first().copied().unwrap_or(0),
            nums.get(1).copied().unwrap_or(0)
        )
    }
}

/// Finds `S-1-<digits>(-<digits>)*` tokens and passes each through [`redact_sid`].
fn replace_sids(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut copied) = (0, 0);
    while i + 4 <= b.len() {
        let starts = b.get(i..i + 4) == Some(b"S-1-".as_slice())
            && i.checked_sub(1)
                .and_then(|k| b.get(k))
                .is_none_or(|&c| !is_word(c));
        if !starts {
            i += 1;
            continue;
        }
        let mut j = i + 4;
        while b.get(j).is_some_and(|&c| {
            c.is_ascii_digit() || (c == b'-' && b.get(j + 1).is_some_and(u8::is_ascii_digit))
        }) {
            j += 1;
        }
        if j == i + 4 {
            i += 1;
            continue;
        }
        out.push_str(&s[copied..i]);
        out.push_str(&redact_sid(&s[i..j]));
        copied = j;
        i = j;
    }
    out.push_str(&s[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Redactor {
        Redactor::new(&["AliceP".to_owned(), "QZ7".to_owned(), "x".to_owned()])
    }

    #[test]
    fn names_are_removed_case_insensitively() {
        assert_eq!(
            r().apply("C:\\Users\\alicep\\x.txt"),
            "C:\\Users\\<redacted>\\x.txt"
        );
        assert_eq!(r().apply("host QZ7 up"), "host <redacted> up");
        assert_eq!(
            r().apply("QZ7K and aQZ7"),
            "QZ7K and aQZ7",
            "short names match whole tokens only"
        );
        assert_eq!(
            r().apply("x marks"),
            "x marks",
            "names under 3 characters are ignored"
        );
    }

    #[test]
    fn guids_macs_and_long_hex_runs_are_removed() {
        let r = Redactor::new(&[]);
        assert_eq!(
            r.apply("{45bd8344-7ed6-49cf-a440-c276c933b053}"),
            "{<redacted>}"
        );
        assert_eq!(r.apply("mac 00:1A:2B:3C:4D:5E."), "mac <redacted>.");
        assert_eq!(r.apply("00-1A-2B-3C-4D-5E"), "<redacted>");
        assert_eq!(r.apply("id 0123456789ABCDEF0"), "id <redacted>");
        assert_eq!(
            r.apply("0xC0000022 VEN_1002&DEV_7550"),
            "0xC0000022 VEN_1002&DEV_7550"
        );
    }

    #[test]
    fn only_well_known_sids_survive() {
        for keep in [
            "S-1-1-0",
            "S-1-5-18",
            "S-1-5-11",
            "S-1-5-32-544",
            "S-1-5-32-558",
            "S-1-16-8192",
            "S-1-5-80-0",
            "S-1-2-1",
        ] {
            assert_eq!(redact_sid(keep), keep);
        }
        assert_eq!(redact_sid("S-1-5-21-1-2-3-1001"), "S-1-5-21-<redacted>");
        assert_eq!(redact_sid("S-1-5-5-0-123456"), "S-1-5-5-<redacted>");
        assert_eq!(redact_sid("S-1-5-80-1-2-3-4-5"), "S-1-5-80-<redacted>");
        assert_eq!(redact_sid("S-1-15-3-1024-1-2-3"), "S-1-15-3-<redacted>");
        assert_eq!(
            Redactor::new(&[]).apply("user S-1-5-21-11-22-33-1001, group S-1-5-32-545"),
            "user S-1-5-21-<redacted>, group S-1-5-32-545"
        );
    }

    /// Regression (SG1-F14): names passed explicitly are redacted like environment names, and the 8.3
    /// short form of a long name is covered.
    #[test]
    fn explicit_names_and_short_forms_are_redacted() {
        let r = Redactor::from_environment_and(&["Longusername".to_owned()]);
        assert_eq!(
            r.apply("C:\\Users\\longusername\\x"),
            "C:\\Users\\<redacted>\\x"
        );
        assert_eq!(
            r.apply("C:\\Users\\LONGUS~1\\x"),
            "C:\\Users\\<redacted>1\\x"
        );
        assert_eq!(short_name_prefix("ab"), None);
        assert_eq!(short_name_prefix("shortnm"), None);
        assert_eq!(short_name_prefix("first last"), Some("firstl~".to_owned()));
    }

    #[test]
    fn non_ascii_text_is_kept_intact() {
        let r = Redactor::new(&["AliceP".to_owned()]);
        assert_eq!(r.apply("é AliceP ü"), "é <redacted> ü");
    }
}
