#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::{Rng, check};
use std::path::PathBuf;

/// Characters the generators draw from: plain text, Windows path characters, every class that must be escaped,
/// and multi-byte characters near the byte budget.
const POOL: &[char] = &[
    'a',
    'Z',
    '0',
    ' ',
    '.',
    '\\',
    '/',
    ':',
    '"',
    '%',
    '<',
    '>',
    '=',
    'é',
    'ß',
    '中',
    '🙂',
    '\u{fffd}',
    '\u{0}',
    '\u{7}',
    '\t',
    '\n',
    '\r',
    '\u{1b}',
    '\u{7f}',
    '\u{85}',
    '\u{9b}',
    '\u{ad}',
    '\u{61c}',
    '\u{200b}',
    '\u{200d}',
    '\u{200e}',
    '\u{200f}',
    '\u{2028}',
    '\u{2029}',
    '\u{202a}',
    '\u{202e}',
    '\u{2060}',
    '\u{2066}',
    '\u{2069}',
    '\u{feff}',
    '\u{fff9}',
    '\u{fffe}',
    '\u{ffff}',
    '\u{e0001}',
    '\u{e0041}',
    '\u{10fffe}',
    '\u{3164}',
    '\u{fe0f}',
    '\u{301}',
];

fn gen_char(rng: &mut Rng) -> char {
    if rng.chance(0.8) {
        POOL[rng.below(POOL.len() as u64) as usize]
    } else {
        // Any scalar value.
        loop {
            if let Some(c) = char::from_u32(rng.below(0x11_0000) as u32) {
                return c;
            }
        }
    }
}

fn gen_text(rng: &mut Rng, max_len: u64) -> String {
    (0..rng.below(max_len + 1)).map(|_| gen_char(rng)).collect()
}

fn check_output(out: &str, max: usize) -> Result<(), String> {
    if out.len() > max {
        return Err(format!("{out:?} is {} bytes, more than {max}", out.len()));
    }
    if let Some(c) = out.chars().find(|&c| needs_escape(c)) {
        return Err(format!("{out:?} keeps {c:?}"));
    }
    Ok(())
}

/// The escaped form of the whole input, without a budget.
fn unbounded(raw: &str) -> String {
    text(raw, usize::MAX)
}

fn text_properties(rng: &mut Rng) -> Result<(), String> {
    let raw = gen_text(rng, 80);
    let max = rng.below(300) as usize;
    let out = text(&raw, max);
    check_output(&out, max)?;
    let full = unbounded(&raw);
    if full.len() <= max {
        if out != full {
            return Err(format!(
                "{raw:?}: {out:?} differs from {full:?} within budget"
            ));
        }
    } else {
        let kept = out.strip_suffix(ELLIPSIS).unwrap_or(&out);
        if !full.starts_with(kept) || (max >= 3 && !out.ends_with(ELLIPSIS)) {
            return Err(format!("{raw:?} cut as {out:?} (max {max})"));
        }
    }
    if !raw.chars().any(needs_escape) && raw.len() <= max && out != raw {
        return Err(format!("clean {raw:?} changed to {out:?}"));
    }
    Ok(())
}

#[test]
fn escaped_text_is_display_safe_bounded_and_a_prefix() {
    check("sanitize-text", 100_000, |rng, _| text_properties(rng));
}

/// Slow tier: 10^6 cases (SG6-02), scaled by `PERFY_TEST_CASES_SCALE`.
#[test]
fn slow_sanitize_text_campaign() {
    check("sanitize-text-slow", 1_000_000, |rng, _| {
        text_properties(rng)
    });
}

#[test]
fn utf16_text_escapes_unpaired_surrogates() {
    check("sanitize-utf16", 100_000, |rng, _| {
        let units: Vec<u16> = (0..rng.below(60))
            .map(|_| match rng.below(4) {
                0 => 0xD800 + rng.below(0x800) as u16,
                1 => b'a' as u16 + rng.below(26) as u16,
                _ => rng.below(0x1_0000) as u16,
            })
            .collect();
        let max = rng.below(300) as usize;
        let out = text_utf16(&units, max);
        check_output(&out, max)?;
        if let Ok(valid) = String::from_utf16(&units)
            && out != text(&valid, max)
        {
            return Err(format!("{units:x?}: {out:?} differs from the UTF-8 form"));
        }
        Ok(())
    });
}

#[test]
fn utf8_bytes_escape_invalid_sequences() {
    check("sanitize-bytes", 100_000, |rng, _| {
        let len = rng.below(60) as usize;
        let raw = rng.bytes(len);
        let max = rng.below(300) as usize;
        let out = text_bytes(&raw, max);
        check_output(&out, max)?;
        if let Ok(valid) = std::str::from_utf8(&raw)
            && out != text(valid, max)
        {
            return Err(format!("{raw:x?}: {out:?} differs from the UTF-8 form"));
        }
        Ok(())
    });
}

#[test]
fn every_named_class_is_escaped() {
    for c in [
        '\u{0}',
        '\u{1f}',
        '\u{7f}',
        '\u{80}',
        '\u{9f}',
        '\r',
        '\n',
        '\t',
        '\u{2028}',
        '\u{2029}',
        '\u{61c}',
        '\u{200e}',
        '\u{200f}',
        '\u{202a}',
        '\u{202e}',
        '\u{2066}',
        '\u{2069}',
        '\u{200b}',
        '\u{feff}',
        '\u{ad}',
        '\u{e0001}',
        '\u{e007f}',
        '\u{fffe}',
        '\u{1ffff}',
        '\u{fdd0}',
        '\u{fe00}',
        '\u{fe0f}',
    ] {
        assert!(needs_escape(c), "{c:?}");
        assert_eq!(
            text(&c.to_string(), 64),
            format!("\\u{{{:x}}}", u32::from(c))
        );
    }
    for c in [
        'a', ' ', '\\', 'é', '中', '🙂', '\u{301}', '\u{fffd}', '\u{e000}', '\u{2800}',
    ] {
        assert!(!needs_escape(c), "{c:?}");
    }
    assert_eq!(text_utf16(&[0x61, 0xDC00, 0x62], 64), "a\\u{dc00}b");
    assert_eq!(text_bytes(b"a\xff\xc3b", 64), "a\\x{ff}\\x{c3}b");
}

#[test]
fn budgets_never_split_an_escape_or_a_character() {
    assert_eq!(text("abcdef", 6), "abcdef");
    assert_eq!(text("abcdefg", 6), "abc\u{2026}");
    assert_eq!(text("ab\u{1b}cd", 9), "ab\u{2026}");
    assert_eq!(text("中中中", 8), "中\u{2026}");
    assert_eq!(text("abcdef", 2), "");
    assert_eq!(text("", 0), "");
}

/// One case of the corpus: the input (as a Rust literal) and its sanitized, redacted output.
fn corpus_line(raw: &str, redaction: &Redaction) -> String {
    format!("{raw:?} => {}\n", redacted(raw, redaction, MAX_DETAIL))
}

/// Injection corpus (BC-16): terminal escapes, forged log lines, bidi spoofing, invisible characters and the path
/// forms that must be redacted. The golden file holds the expected outputs.
#[test]
fn injection_corpus_matches_the_golden() {
    let data = PathBuf::from(r"D:\PerfyData\console");
    let profile = PathBuf::from(r"E:\Profiles\sample-user");
    let r = Redaction::new(Some(&data), &[&profile]);
    let corpus = [
        "plain.exe",
        "evil\u{1b}[2J\u{1b}[31mred.exe",
        "line one\r\n2026-10-04T00:00:00Z ERROR forged record",
        "invoice\u{202e}gpj.exe",
        "abc\u{2066}def\u{2069}",
        "zero\u{200b}width\u{feff}bom",
        "osc\u{1b}]8;;https://example.invalid\u{7}link\u{1b}]8;;\u{7}",
        "c1\u{9b}31m",
        "tag\u{e0041}\u{e007f}",
        "nul\u{0}byte",
        "the store cannot be read: D:\\PerfyData\\console\\perfy.db: database is locked",
        "d:/perfydata/CONSOLE/perfy.db-wal",
        r"D:\PerfyData\console2\other.db",
        r"C:\Users\sample-user\AppData\Local\Temp\x.log",
        r"\\?\C:\Users\Sample-User\file.txt",
        r"c:/users/sample-user",
        r"C:\Users\Public\Documents\shared.txt",
        r"C:\Users\Default\NTUSER.DAT",
        r"E:\Profiles\sample-user\Desktop",
        r"E:\Profiles\sample-user2\Desktop",
        r"path 'C:\Users\a b' quoted",
        r"C:\Users\O'Brien\AppData\Local\x.dll: denied",
        r"profile 'C:\Users\O'Brien' quoted",
        "a\u{2028}b\u{2029}c",
    ];
    let mut out = String::new();
    for raw in corpus {
        out.push_str(&corpus_line(raw, &r));
    }
    out.push_str(&corpus_line(&"x".repeat(300), &r));
    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/sanitize-corpus.txt");
    perfy_testkit::golden::assert_text(&golden, &out);
}

/// A name the generators never produce by chance: the filler alphabet has no `q`.
fn gen_name(rng: &mut Rng) -> String {
    let mut n = String::from("q");
    for _ in 0..3 + rng.below(8) {
        n.push(char::from(b'q' + rng.below(10) as u8));
    }
    n
}

/// `text` with random letter case and random separators.
fn vary(rng: &mut Rng, text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\\' | '/' if rng.chance(0.5) => '/',
            '\\' | '/' => '\\',
            c if rng.chance(0.5) => c.to_ascii_uppercase(),
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

fn filler(rng: &mut Rng) -> String {
    const PARTS: &[&str] = &[
        " ", ": ", "error ", "\"", "'", "(", ")", "\\", "file.db", "\n", "\u{1b}", "é", "x:", "C:",
        "abc",
    ];
    (0..rng.below(5))
        .map(|_| PARTS[rng.below(PARTS.len() as u64) as usize])
        .collect()
}

fn redaction_properties(rng: &mut Rng) -> Result<(), String> {
    let user = gen_name(rng);
    let other = gen_name(rng);
    let second = gen_name(rng);
    let data = format!(r"D:\{other}\data");
    let profile = format!(r"F:\Home\{user}");
    // N4-W2P-04: a given profile under `\Users\` too, which each users-folder form below starts.
    let users_profile = format!(r"C:\Users\{user}");
    let r = Redaction::new(
        Some(Path::new(&data)),
        &[Path::new(&profile), Path::new(&users_profile)],
    );
    let forms = [
        format!(r"C:\Users\{user}"),
        format!(r"C:\Users\{user}\AppData\x.log"),
        // B1-F06: a folder name with a space, ended by a separator or by its opening quote.
        format!(r"C:\Users\{user} {second}\AppData\x.log"),
        format!(r"'C:\Users\{user} {second}'"),
        profile.clone(),
        format!(r"{profile}\Documents"),
        // SG3A-F04: the NT device and UNC forms.
        format!(r"\Device\HarddiskVolume3\Users\{user}\x.exe"),
        format!(r"\\host\C$\Users\{user}\x"),
        // SG3AR-F04: the long UNC, MUP and volume forms.
        format!(r"\\?\UNC\host\share\Users\{user}\x.exe"),
        format!(r"\??\UNC\host\C$\Users\{user}\x.exe"),
        format!(r"\Device\Mup\;Z:0000000000012345\host\share\Users\{user}\x.exe"),
        format!(r"\\?\Volume{{01234567-89ab-cdef-0123-456789abcdef}}\Users\{user}\x.exe"),
        // N4-TLS-05: an apostrophe inside the name, plain, quoted, spaced and under a UNC share.
        format!(r"C:\Users\{user}'{second}\AppData\x.log"),
        format!(r"'C:\Users\{user}'{second}'"),
        format!(r"C:\Users\{user} {second}'{user}\x"),
        format!(r"\\host\C$\Users\{second}'{user}\x"),
        // N4-W2P-04: a share name that ends with an apostrophe or holds two.
        format!(r"\\host\share'\Users\{user}\x"),
        format!(r"\\host\it''s\Users\{second}'{user}\x"),
        data.clone(),
        format!(r"{data}\perfy.db"),
        format!(r"\\?\{data}\perfy.db-wal"),
    ];
    let mut raw = filler(rng);
    for _ in 0..1 + rng.below(3) {
        let form = &forms[rng.below(forms.len() as u64) as usize];
        raw.push_str(&vary(rng, form));
        // The data directory matches only as a whole folder name.
        raw.push(' ');
        raw.push_str(&filler(rng));
    }
    let out = redacted(&raw, &r, usize::MAX).to_lowercase();
    for secret in [&user, &other, &second] {
        if out.contains(secret.as_str()) {
            return Err(format!("{raw:?} -> {out:?} keeps {secret}"));
        }
    }
    Ok(())
}

#[test]
fn profile_and_data_paths_never_survive_redaction() {
    check("sanitize-redaction", 100_000, |rng, _| {
        redaction_properties(rng)
    });
}

/// SG2 B1-F06 (BC-19): a `<drive>:\Users\<name>` folder whose name holds spaces is redacted whole when a separator
/// or the quote that opened the path ends it; an unquoted name followed by other words keeps those words.
#[test]
fn profile_folder_names_with_spaces_are_redacted_whole() {
    let r = Redaction::new(None, &[]);
    for (raw, want) in [
        (r"path 'C:\Users\a b' quoted", "path '%USERPROFILE%' quoted"),
        (
            r#"open "C:\Users\Ann Lee Smith\x.txt" failed"#,
            r#"open "%USERPROFILE%\x.txt" failed"#,
        ),
        (
            r"C:\Users\Ann Lee\AppData\x.dll: denied",
            r"%USERPROFILE%\AppData\x.dll: denied",
        ),
        (r"c:/users/ann lee/x", "%USERPROFILE%/x"),
        (
            r"C:\Users\bob failed to open the file",
            "%USERPROFILE% failed to open the file",
        ),
        (r"C:\Users\bob: denied", "%USERPROFILE%: denied"),
        (r"'C:\Users\bob' and 'x'", "'%USERPROFILE%' and 'x'"),
        // More than three spaces is not taken for a name.
        (r"C:\Users\a b c d e\x", r"%USERPROFILE% b c d e\x"),
        (r"C:\Users\Public Docs\x", r"%USERPROFILE%\x"),
    ] {
        assert_eq!(r.apply(raw), want, "{raw}");
    }
}

/// N4-TLS-05 (BC-19): an apostrophe followed by a name character is part of a profile folder's name, as in the report
/// scrub, so `C:\Users\O'Brien` is redacted whole in every root form the redactor knows, plain, quoted with either
/// quote and spaced, and so is a profile under a host, share or volume name that holds apostrophes or ends with one
/// (N4-W2P-04); an apostrophe before anything else (the end, a space, a separator, another apostrophe) still ends a
/// profile folder's name, the rule both scanners share (whether two apostrophes or an apostrophe before a space
/// should continue it is open with SG2-B1-F06). The spaced-name rule stays (SG2-B1-F06): an unquoted name followed by
/// other words keeps them.
#[test]
fn profile_folder_names_with_an_apostrophe_are_redacted_whole() {
    let r = Redaction::new(None, &[]);
    for (raw, want) in [
        (
            r"C:\Users\O'Brien\AppData\x.dll: denied",
            r"%USERPROFILE%\AppData\x.dll: denied",
        ),
        (r"c:/users/o'brien/x", "%USERPROFILE%/x"),
        (r"'C:\Users\O'Brien' and 'x'", "'%USERPROFILE%' and 'x'"),
        (
            r#"open "C:\Users\O'Brien\x.txt" failed"#,
            r#"open "%USERPROFILE%\x.txt" failed"#,
        ),
        (r"C:\Users\O'Brien failed", "%USERPROFILE% failed"),
        (r"C:\Users\Mary O'Brien\x", r"%USERPROFILE%\x"),
        (r"'C:\Users\Mary O'Brien'", "'%USERPROFILE%'"),
        (r"C:\Users\D'Arcy-O'Neil\x", r"%USERPROFILE%\x"),
        (
            r"\Device\HarddiskVolume3\Users\O'Brien\x.exe",
            r"%USERPROFILE%\x.exe",
        ),
        (r"\\host\C$\Users\O'Brien\x", r"%USERPROFILE%\x"),
        (
            r"\\?\UNC\host\share\Users\O'Brien\x.exe",
            r"%USERPROFILE%\x.exe",
        ),
        (
            r"\??\UNC\host\C$\Users\O'Brien\x.exe",
            r"%USERPROFILE%\x.exe",
        ),
        (
            r"\Device\Mup\;Z:0001\host\share\Users\O'Brien\x.exe",
            r"%USERPROFILE%\x.exe",
        ),
        (
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\Users\O'Brien\x.exe",
            r"%USERPROFILE%\x.exe",
        ),
        (r"\\?\C:\Users\O'Brien\x", r"\\?\%USERPROFILE%\x"),
        (r"\??\C:\Users\O'Brien\x.sys", r"\??\%USERPROFILE%\x.sys"),
        (r"\\host\it's\Users\bob\x", r"%USERPROFILE%\x"),
        // N4-W2P-04: a host, share or volume name that ends with an apostrophe or holds two.
        (r"\\host\share'\Users\bob\x", r"%USERPROFILE%\x"),
        (r"\\host\it''s\Users\bob\x", r"%USERPROFILE%\x"),
        (r"\\host'\C$\Users\bob\x", r"%USERPROFILE%\x"),
        (r"\Device\Mup\host\share'\Users\bob\x", r"%USERPROFILE%\x"),
        (r"\\?\UNC\host\share'\Users\bob\x", r"%USERPROFILE%\x"),
        (r"\??\UNC\host\share''\Users\bob\x", r"%USERPROFILE%\x"),
        (r"\Device\HarddiskVolume3'\Users\bob\x", r"%USERPROFILE%\x"),
        (r"C:\Users\bob'", "%USERPROFILE%'"),
        (r"C:\Users\bob' x", "%USERPROFILE%' x"),
        (r"C:\Users\bob'\x", r"%USERPROFILE%'\x"),
        (r"C:\Users\bob''x", "%USERPROFILE%''x"),
        (r"C:\Users\O'Brien and more", "%USERPROFILE% and more"),
    ] {
        assert_eq!(r.apply(raw), want, "{raw}");
    }
    assert_eq!(r.apply(r"C:\Users\Public's\x"), r"%USERPROFILE%\x");
    assert_eq!(r.apply(r"C:\Users\Public\x"), r"C:\Users\Public\x");
}

/// N4-W2P-04 (BC-19): a given profile that only starts a `\Users\<name>` folder's name (`C:\Users\Mary` in
/// `C:\Users\Mary'Ann`, `Maryann`, `Mary O'Brien`) is redacted with the whole name: at one position, the longer of the
/// given-profile match and the users-folder match wins, so none of the name is left after the mark.
#[test]
fn a_given_profile_that_starts_a_longer_folder_name_is_redacted_with_it() {
    let r = Redaction::new(None, &[Path::new(r"C:\Users\Mary")]);
    for (raw, want) in [
        (r"C:\Users\Mary'Ann\x", r"%USERPROFILE%\x"),
        (r"C:\Users\Maryann\x", r"%USERPROFILE%\x"),
        (r"C:\Users\Mary O'Brien\x", r"%USERPROFILE%\x"),
        (r"c:/users/mary'ann/x", "%USERPROFILE%/x"),
        (r"C:\Users\Mary\x", r"%USERPROFILE%\x"),
        (r"C:\Users\Mary failed", "%USERPROFILE% failed"),
    ] {
        assert_eq!(r.apply(raw), want, "{raw}");
    }
}

/// W2PR-F04 (BC-19): a given profile outside `\Users\` (a moved profiles folder, `USERPROFILE` pointing there) that
/// only starts a folder's name is redacted with the whole name too, by the same name rule; the profile itself, its
/// subfolders and the words after it stay as before.
#[test]
fn a_given_profile_outside_users_that_starts_a_longer_folder_name_is_redacted_with_it() {
    let r = Redaction::new(None, &[Path::new(r"D:\Profiles\Mary")]);
    for (raw, want) in [
        (r"D:\Profiles\Mary'Ann\x", r"%USERPROFILE%\x"),
        (r"D:\Profiles\Maryann\x", r"%USERPROFILE%\x"),
        (r"D:\Profiles\Mary O'Brien\x", r"%USERPROFILE%\x"),
        (r"'D:\Profiles\Mary Ann' x", "'%USERPROFILE%' x"),
        (r"D:\Profiles\Mary\x", r"%USERPROFILE%\x"),
        (r"D:\Profiles\Mary's\x", r"%USERPROFILE%\x"),
        (r"D:\Profiles\Mary failed", "%USERPROFILE% failed"),
        (r"D:\Profiles\Mary", "%USERPROFILE%"),
    ] {
        assert_eq!(r.apply(raw), want, "{raw}");
    }
}

/// SG3A-F04 (BC-19): the NT form of a profile path (`NtQuerySystemInformation` class 88, kernel and ETW paths) and
/// its other rooted forms are redacted like the drive form; the logger redacts every message this way.
#[test]
fn nt_device_and_unc_profile_paths_are_redacted() {
    let r = Redaction::new(None, &[]);
    for (raw, want) in [
        (
            r"agent connected: session 1, PID 4, image \Device\HarddiskVolume3\Users\bob\git\perfy-agent.exe",
            r"agent connected: session 1, PID 4, image %USERPROFILE%\git\perfy-agent.exe",
        ),
        (
            r"\device\harddiskvolume12\users\Ann Lee\x",
            r"%USERPROFILE%\x",
        ),
        (r"\??\C:\Users\bob\x.sys", r"\??\%USERPROFILE%\x.sys"),
        (r"\\?\C:\Users\bob\x", r"\\?\%USERPROFILE%\x"),
        (r"\\host\C$\Users\bob\x", r"%USERPROFILE%\x"),
        (r"//host/c$/users/bob/x", "%USERPROFILE%/x"),
    ] {
        assert_eq!(r.apply(raw), want, "{raw}");
    }
    for kept in [
        r"\Device\HarddiskVolume3\Program Files\Perfy\perfy-agent.exe",
        r"\Device\HarddiskVolume3\Users\Public\x",
        r"\Device\\Users\bob",
        r"\\host\Users\bob",
        r"relative\Users\ann",
    ] {
        assert_eq!(r.apply(kept), kept, "{kept}");
    }
}

/// SG3AR-F04: the long forms of UNC and volume roots (the review's probe): `\\?\UNC\`, `\??\UNC\`,
/// `\Device\Mup\` with or without a redirector component, and `\\?\Volume{GUID}\`.
#[test]
fn long_unc_mup_and_volume_profile_paths_are_redacted() {
    let r = Redaction::new(None, &[]);
    for raw in [
        r"\\?\UNC\host\share\Users\bob\x.exe",
        r"\??\UNC\host\C$\Users\bob\x.exe",
        r"\Device\Mup\host\share\Users\bob\x.exe",
        r"\Device\Mup\;Z:000000000001a2b3\host\share\Users\bob\x.exe",
        r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\Users\bob\x.exe",
        r"\??\Volume{01234567-89ab-cdef-0123-456789abcdef}\Users\bob\x.exe",
        r"//?/unc/host/share/users/bob/x.exe",
    ] {
        let got = r.apply(raw);
        assert!(!got.contains("bob"), "{raw} -> {got}");
        assert!(got.starts_with("%USERPROFILE%"), "{raw} -> {got}");
    }
    assert_eq!(
        r.apply(r"image \Device\Mup\;Z:0001\host\share\Users\Ann Lee\x.exe"),
        r"image %USERPROFILE%\x.exe"
    );
    assert_eq!(
        r.apply(r"\\?\GLOBALROOT\Device\HarddiskVolume3\Users\bob\x.exe"),
        r"\\?\GLOBALROOT%USERPROFILE%\x.exe"
    );
    for kept in [
        r"\\?\UNC\host\share\Program Files\x.exe",
        r"\Device\Mup\host\share\Users\Public\x",
        r"\\?\Volume{}\Users\bob",
        r"\\?\Volume{xyz}\Users\bob",
        r"\\.\pipe\Users\bob",
    ] {
        assert_eq!(r.apply(kept), kept, "{kept}");
    }
}

#[test]
fn redaction_keeps_other_folders_and_names() {
    let r = Redaction::new(
        Some(Path::new(r"D:\Data\perfy")),
        &[Path::new(r"E:\Home\ann")],
    );
    for kept in [
        r"D:\Data\perfy2\x",
        r"C:\Users\Public\x",
        r"C:\Program Files\Perfy\perfy-collector.exe",
        "no path at all",
        r"relative\Users\ann",
    ] {
        assert_eq!(r.apply(kept), kept, "{kept}");
    }
    assert_eq!(r.apply(r"D:\Data\perfy"), "<data>");
    assert_eq!(r.apply(r"e:\home\ANN\y"), r"%USERPROFILE%\y");
    // A longer folder name that starts with a profile's name is redacted whole: a part of it would show otherwise
    // (W2PR-F04; it left the rest of the name before).
    assert_eq!(r.apply(r"E:\Home\anna\x"), r"%USERPROFILE%\x");
    assert_eq!(
        Redaction::none().apply(r"C:\Users\ann\z"),
        r"%USERPROFILE%\z"
    );
    // A drive root or a short path is not a data directory: nothing would stay readable.
    let roots = Redaction::new(Some(Path::new(r"C:\")), &[Path::new("C:")]);
    assert_eq!(roots.apply(r"C:\Windows"), r"C:\Windows");
}

/// Checks the Markdown safety of `out`: every backslash introduces an escape of a special character, no special
/// character stands alone, no autolink opening remains, every `@` is bracketed, the budget holds.
fn markdown_safe(out: &str, max: usize) -> Result<(), String> {
    if out.len() > max {
        return Err(format!("{out:?} above {max} bytes"));
    }
    // SG3A-F10: no block construct at the start (indented code, list item, rule, setext underline).
    let digits = out.chars().take_while(char::is_ascii_digit).count();
    let after_digits = out.chars().nth(digits);
    let list_end = matches!(out.chars().nth(digits + 1), None | Some(' '));
    if out.starts_with(' ')
        || (digits == 0 && matches!(after_digits, Some('-' | '+' | '=')))
        || ((1..=9).contains(&digits) && matches!(after_digits, Some('.' | ')')) && list_end)
    {
        return Err(format!("{out:?}: starts a Markdown block"));
    }
    let mut chars = out.chars().enumerate().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            match chars.next().map(|(_, n)| n) {
                Some(n) if MARKDOWN_SPECIALS.contains(n) => {}
                // A leading `-`, `+`, `=` or the `.` after a leading list number.
                Some(n) if MARKDOWN_LEADING.contains(n) && i == digits => {}
                other => return Err(format!("{out:?}: backslash before {other:?}")),
            }
        } else if MARKDOWN_SPECIALS.contains(c) {
            return Err(format!("{out:?}: bare {c:?}"));
        } else if needs_escape(c) {
            return Err(format!("{out:?}: raw {c:?}"));
        }
    }
    let lower = out.to_ascii_lowercase();
    for bad in ["http://", "https://", "ftp://", "www."] {
        if lower.contains(bad) {
            return Err(format!("{out:?} keeps {bad}"));
        }
    }
    // Every `@`, not only the first (SG3A-F19).
    for (i, _) in out.match_indices('@') {
        if !out[..i].ends_with("\\[") {
            return Err(format!("{out:?}: unbracketed @"));
        }
    }
    Ok(())
}

fn markdown_properties(rng: &mut Rng) -> Result<(), String> {
    const EXTRA: &[&str] = &[
        "http://", "HTTPS://", "www.", "@", "`", "*", "_", "[", "](", "![", "<a>", "&#x202e;", "|",
        "#", "$x$", "- ", "+ ", "1. ", "12) ", "---", "===", "    ", "-1.5",
    ];
    // Half of the texts start with a block construct (SG3A-F10).
    const LEADING: &[&str] = &[
        "- ",
        "+ ",
        "1. ",
        "123456789. ",
        "1234567890. ",
        "---",
        "===",
        "    x",
        "  - y",
    ];
    let mut raw = String::new();
    if rng.chance(0.5) {
        raw.push_str(LEADING[rng.below(LEADING.len() as u64) as usize]);
    }
    for _ in 0..rng.below(40) {
        if rng.chance(0.3) {
            raw.push_str(EXTRA[rng.below(EXTRA.len() as u64) as usize]);
        } else {
            raw.push(POOL[rng.below(POOL.len() as u64) as usize]);
        }
    }
    let max = rng.below(400) as usize;
    markdown_safe(&markdown(&raw, max), max)
}

#[test]
fn markdown_escapes_specials_and_defangs_links() {
    assert_eq!(markdown("C:\\Tools\\bin", 100), "C:\\\\Tools\\\\bin");
    assert_eq!(
        markdown("[x](javascript:y)", 100),
        "\\[x\\]\\(javascript:y\\)"
    );
    assert_eq!(markdown("![i](http://e)", 100), "\\!\\[i\\]\\(hxxp://e\\)");
    assert_eq!(
        markdown("see www.example.com", 100),
        "see www\\[.\\]example.com"
    );
    assert_eq!(markdown("a@b.c", 100), "a\\[@\\]b.c");
    assert_eq!(
        markdown("**bold** `code` <b>", 100),
        "\\*\\*bold\\*\\* \\`code\\` \\<b\\>"
    );
    assert_eq!(markdown("a\u{202e}b", 100), "a\\\\u\\{202e\\}b");
    assert_eq!(markdown("&lt; | #", 100), "\\&lt; \\| \\#");
    assert_eq!(markdown("plain é 99.6 %", 100), "plain é 99.6 %");
    for max in 0..30 {
        markdown_safe(&markdown("[link](https://x) & ** \u{1b}", max), max)
            .expect("safe at every budget");
    }
}

#[test]
fn markdown_output_is_safe_and_bounded() {
    check("sanitize-markdown", 100_000, |rng, _| {
        markdown_properties(rng)
    });
}

/// Slow tier: 10^6 cases (advisor.md §9, SG6-02).
#[test]
fn slow_sanitize_markdown_campaign() {
    check("sanitize-markdown-slow", 1_000_000, |rng, _| {
        markdown_properties(rng)
    });
}

/// SG3A-F09 (BC-16): every Default_Ignorable_Code_Point of Unicode 16 (DerivedCoreProperties.txt) is escaped; the
/// variation selectors U+FE00-U+FE0F were missing.
const DEFAULT_IGNORABLE: [(u32, u32); 17] = [
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x061C, 0x061C),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x206F),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFF8),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

#[test]
fn every_default_ignorable_code_point_is_escaped() {
    for (from, to) in DEFAULT_IGNORABLE {
        for u in from..=to {
            let Some(c) = char::from_u32(u) else { continue };
            assert!(needs_escape(c), "U+{u:04X}");
            assert!(!is_visible(c), "U+{u:04X}");
        }
    }
}

/// A visible character shows a glyph: white space, escaped characters and the Braille blank do not.
#[test]
fn visible_characters_show_a_glyph() {
    for c in ['a', '中', '🙂', '\u{301}', '.', '\u{fffd}'] {
        assert!(is_visible(c), "{c:?}");
    }
    for c in [
        ' ', '\u{a0}', '\u{3000}', '\u{2800}', '\u{200b}', '\u{fe0f}', '\n',
    ] {
        assert!(!is_visible(c), "{c:?}");
    }
}

/// SG3A-F10: data that would start a list item, a rule, a setext underline or an indented code block is escaped at
/// the start of the text (where a report places it after `- `); `$` (GitHub math) is escaped everywhere.
#[test]
fn markdown_escapes_leading_block_constructs() {
    for (raw, want) in [
        ("- item", "\\- item"),
        ("+ item", "\\+ item"),
        ("1. step", "1\\. step"),
        ("12) step", "12\\) step"),
        ("---", "\\---"),
        ("===", "\\==="),
        ("    code", "code"),
        ("  - nested", "\\- nested"),
        ("-1.5 °C", "\\-1.5 °C"),
        ("a - b", "a - b"),
        ("99.6 %", "99.6 %"),
        ("1234567890. big", "1234567890. big"),
        ("$x^2$", "\\$x^2\\$"),
    ] {
        assert_eq!(markdown(raw, 100), want, "{raw:?}");
        markdown_safe(&markdown(raw, 100), 100).expect(raw);
    }
}
