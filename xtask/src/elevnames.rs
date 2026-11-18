//! The elevated-test name check (N3F-F03, N4-BRK-01, N4-DSR-B-02, N4-W2P-01, N4-W2P-03, W2PR-F03, W2S-F03,
//! DEC-169): which tests of `crates/perfy-elevated-tests` may run in which staged batch, read from the crate's source.
//!
//! The check reads `src/lib.rs` as Rust tokens ([`lex`]: comments left out, and only outside literals; every literal
//! read as its value, escapes and line continuations resolved) and `Cargo.toml` (the library is the only target).
//! It lives here, not in the crate, so that no staged code holds the names it looks for or the helpers that build
//! them, and so that checking a staged test binary never means running it (W2PR Q1, W2S-F01, W2S-F07). It is a lint
//! of the tokens, and its rules catch the forms they list only (N118-SR-02, N118-SR-04): a name split anywhere but at
//! its separator, built from characters, reversed, or read from a file at run or compile time is not seen, and a
//! test can still find its own binary without the forms refused here (by listing the payload folder, or through its
//! process ID). The controls behind the lint are the payload refusal of the staged runner (no broker in the staging
//! folder), the `PAWNIO_TEST_STEPS` check of the `pawnio_` tests, and for an executable outside the staging folder
//! the review of each `v9_` test before its batch (N4-W2P-03).
//!
//! Where it runs: the gate's step `elevated test names` ([`gate`]: the working tree, and the debug test binary's
//! `--list` against the names found, N4-W2P-01); `cargo xtask hardening`, on the working tree before it builds, and
//! for each release test binary whose checks pass it writes a record ([`record_path`], [`render_record`]: SHA-256,
//! commit, clean build inputs); and `cargo xtask stage`, which accepts a test binary payload only with that record for
//! its SHA-256 from the current commit and a clean tree, and checks the committed source of that commit again
//! ([`stage_problems`], [`committed_problems`]). No built binary is run by `hardening` or `stage`. The tie between a
//! staged binary and the checked source is the record: weaker than the binary's own check in that the release
//! build's test list is not compared with the source (a test that only that build holds, in a form the token rules do
//! not see, would pass), and, being a file under `target\`, it binds a hash to a commit against mistakes, not against
//! a process of the same user, which could change the sources as well (W2S-F07).

use std::path::{Path, PathBuf};

/// The crate the check reads, relative to the repository root.
pub const CRATE_DIR: &str = "crates/perfy-elevated-tests";

/// The test-name prefixes: `v9_` (the staged runner's selection), `user_` (non-elevated, every gate) and `pawnio_` (a
/// PawnIO batch after its gate).
pub const PREFIXES: [&str; 3] = ["v9_", "user_", "pawnio_"];

/// What only a `pawnio_` test may name, lower case, in a literal of the test (its body or its attributes): the
/// broker's image, PawnIO (its folder argument, and the prefix that selects the `pawnio_` tests in a libtest
/// filter), the module's step functions (`Invoke-Perfy*`, which start staged executables) and the M0b SDK probe
/// (`rm_probe`, a hardware path).
pub const PAWNIO_ONLY: [&str; 4] = ["perfy-broker", "pawnio", "invoke-perfy", "rm_probe"];

/// Pairs of words that, both in the literals of one test body, build one of [`PAWNIO_ONLY`] at run time
/// (`["perfy", "-broker.exe"].concat()`, `format!("perfy-{}.exe", "broker")`), lower case: each name split at its
/// separator, and the SDK probe's on either side of its underscore (N4-W2P-03).
pub const PIECES: [(&str, &str); 4] = [
    ("perfy", "broker"),
    ("invoke", "perfy"),
    ("rm", "_probe"),
    ("rm_", "probe"),
];

/// The tests that may name `current_exe`: the planted-DLL test copies its own binary and runs the copy with `--list`
/// (SG1-05). Anywhere else the identifier is refused, so that no test starts its own binary to run another test in a
/// child process (W2S-F03).
pub const CURRENT_EXE_TESTS: [&str; 1] = ["v9_planted_dll_next_to_a_staged_exe_is_not_loaded"];

/// The names of the test binary, lower case: no literal holds one, so that no test finds the staged copy of its own
/// binary in the payload folder to start it (W2S-F03).
pub const TEST_BINARY_NAMES: [&str; 2] = ["perfy_elevated_tests", "perfy-elevated-tests"];

/// The one file the crate may compile in (`include_bytes!`): the module text of its `user_` tests (N118-SR-03). It
/// names the broker; a test that searched it would take a name from a file, which this lint does not see (the review
/// of each `v9_` test is the control).
pub const MODULE_INCLUDE: &str = "../../../scripts/admin/PerfyAdmin.psm1";

/// One token of [`lex`]: Rust source without its comments and white space.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    /// An identifier or keyword (a raw identifier without its `r#`).
    Ident(String),
    /// A string, byte-string, C-string or raw-string literal, as its value: escapes and line continuations
    /// resolved.
    Str(String),
    /// A character or byte literal.
    Char,
    /// A lifetime or a label.
    Lifetime,
    /// A number literal.
    Number,
    /// One punctuation character.
    Punct(char),
}

/// The value of the escape at `chars[*i]` (after its backslash), moving `*i` past it; `None` for a line
/// continuation (the line end and the next line's leading white space are skipped) or a malformed escape.
fn escape(chars: &[char], i: &mut usize, line: &mut usize) -> Option<char> {
    let c = *chars.get(*i)?;
    *i += 1;
    match c {
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        '0' => Some('\0'),
        '\\' | '\'' | '"' => Some(c),
        'x' => {
            let hex: String = chars.get(*i..*i + 2)?.iter().collect();
            *i += 2;
            u8::from_str_radix(&hex, 16).ok().map(char::from)
        }
        'u' => {
            if chars.get(*i) != Some(&'{') {
                return None;
            }
            let close = (*i..chars.len().min(*i + 10)).find(|&j| chars[j] == '}')?;
            let hex: String = chars[*i + 1..close].iter().filter(|c| **c != '_').collect();
            *i = close + 1;
            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
        }
        '\n' | '\r' => {
            if c == '\n' {
                *line += 1;
            }
            while chars.get(*i).is_some_and(|c| c.is_whitespace()) {
                if chars[*i] == '\n' {
                    *line += 1;
                }
                *i += 1;
            }
            None
        }
        _ => None,
    }
}

/// `source` as tokens, each with the line it starts on. Comments (nested block comments included) are left out,
/// and only outside literals: a literal line that starts with `//` is literal text. An unterminated literal or
/// comment is an error naming its line.
fn lex(source: &str) -> Result<Vec<(usize, Tok)>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    let at = |j: usize| chars.get(j).copied();
    while let Some(c) = at(i) {
        let start = line;
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(i + 1) == Some('/') {
            while at(i).is_some_and(|c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == Some('*') {
            let mut depth = 0usize;
            loop {
                match (at(i), at(i + 1)) {
                    (Some('/'), Some('*')) => {
                        depth += 1;
                        i += 2;
                    }
                    (Some('*'), Some('/')) => {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    }
                    (Some(c), _) => {
                        if c == '\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                    (None, _) => return Err(format!("line {start}: an unterminated comment")),
                }
            }
        } else if c == '"' {
            i += 1;
            out.push((start, Tok::Str(quoted(&chars, &mut i, &mut line, start)?)));
        } else if c == '\'' {
            if at(i + 1) == Some('\\') {
                i += 2;
                let _ = escape(&chars, &mut i, &mut line);
                if at(i) != Some('\'') {
                    return Err(format!("line {start}: an unterminated character literal"));
                }
                i += 1;
                out.push((start, Tok::Char));
            } else if at(i + 2) == Some('\'') {
                i += 3;
                out.push((start, Tok::Char));
            } else {
                i += 1;
                while at(i).is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    i += 1;
                }
                out.push((start, Tok::Lifetime));
            }
        } else if c.is_ascii_digit() {
            while at(i).is_some_and(|c| c.is_alphanumeric() || c == '_')
                || (at(i) == Some('.') && at(i + 1).is_some_and(|c| c.is_ascii_digit()))
            {
                i += 1;
            }
            out.push((start, Tok::Number));
        } else if c.is_alphabetic() || c == '_' {
            let begin = i;
            while at(i).is_some_and(|c| c.is_alphanumeric() || c == '_') {
                i += 1;
            }
            let word: String = chars[begin..i].iter().collect();
            match (word.as_str(), at(i)) {
                ("r" | "br" | "cr", Some('#' | '"')) => {
                    let mut hashes = 0usize;
                    while at(i + hashes) == Some('#') {
                        hashes += 1;
                    }
                    if at(i + hashes) != Some('"') {
                        if word == "r" && hashes == 1 {
                            // A raw identifier: `r#name`.
                            i += 1;
                            let begin = i;
                            while at(i).is_some_and(|c| c.is_alphanumeric() || c == '_') {
                                i += 1;
                            }
                            out.push((start, Tok::Ident(chars[begin..i].iter().collect())));
                            continue;
                        }
                        return Err(format!("line {start}: a malformed raw literal"));
                    }
                    i += hashes + 1;
                    let close: Vec<char> = std::iter::once('"')
                        .chain(std::iter::repeat_n('#', hashes))
                        .collect();
                    let begin = i;
                    loop {
                        if chars.get(i..i + close.len()) == Some(&close[..]) {
                            break;
                        }
                        match at(i) {
                            Some(c) => {
                                if c == '\n' {
                                    line += 1;
                                }
                                i += 1;
                            }
                            None => {
                                return Err(format!("line {start}: an unterminated raw string"));
                            }
                        }
                    }
                    out.push((start, Tok::Str(chars[begin..i].iter().collect())));
                    i += close.len();
                }
                ("b" | "c", Some('"')) => {
                    i += 1;
                    out.push((start, Tok::Str(quoted(&chars, &mut i, &mut line, start)?)));
                }
                ("b", Some('\'')) => {
                    i += 1;
                    if at(i) == Some('\\') {
                        i += 1;
                        let _ = escape(&chars, &mut i, &mut line);
                    } else {
                        i += 1;
                    }
                    if at(i) != Some('\'') {
                        return Err(format!("line {start}: an unterminated byte literal"));
                    }
                    i += 1;
                    out.push((start, Tok::Char));
                }
                _ => out.push((start, Tok::Ident(word))),
            }
        } else {
            i += 1;
            out.push((start, Tok::Punct(c)));
        }
    }
    Ok(out)
}

/// The value of a quoted literal whose opening quote is before `chars[*i]`, moving `*i` past its closing quote.
fn quoted(chars: &[char], i: &mut usize, line: &mut usize, start: usize) -> Result<String, String> {
    let mut value = String::new();
    loop {
        match chars.get(*i).copied() {
            Some('"') => {
                *i += 1;
                return Ok(value);
            }
            Some('\\') => {
                *i += 1;
                if let Some(c) = escape(chars, i, line) {
                    value.push(c);
                }
            }
            Some(c) => {
                if c == '\n' {
                    *line += 1;
                }
                value.push(c);
                *i += 1;
            }
            None => return Err(format!("line {start}: an unterminated string")),
        }
    }
}

/// The index of the token that closes the bracket `open` at `toks[at]` (`close` at the same depth).
fn matching(toks: &[(usize, Tok)], at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (j, (_, t)) in toks.iter().enumerate().skip(at) {
        if *t == Tok::Punct(open) {
            depth += 1;
        } else if *t == Tok::Punct(close) {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(j);
            }
        }
    }
    None
}

/// A test found by [`source_problems`]: its name, the token range of the item (marker to closing brace) and of its
/// body (braces included).
struct Test {
    name: String,
    item: std::ops::Range<usize>,
    body: std::ops::Range<usize>,
}

/// The test names of `source` (the text of the crate's `src/lib.rs`) and what keeps a test from running elevated in
/// a batch it was not written for (BC-1190, BC-2800). The rules:
///
/// - Every test (`#[test]` and a plain `fn`) is named `v9_`, `user_` or `pawnio_` ([`PREFIXES`]), then lower-case
///   letters, digits and underscores; its body runs from the brace after its name to the matching brace.
/// - Every test is in this file and read by this check: a module file (`mod x;` after any visibility or attribute),
///   the `include` macro in any form, a `path` attribute and the identifier `test` outside the plain marker and
///   `#[cfg(test)]` (another form of the marker, which one build can turn on alone, N4-W2P-01) are refused, and so
///   are a marker inside a test and a marker on anything but a plain `fn`.
/// - Only a `pawnio_` test names the broker, PawnIO, a step function of the module or the SDK probe
///   ([`PAWNIO_ONLY`], in any case, in its body or its attributes): such a literal anywhere else is refused, and so
///   is a test body whose literals hold both words of a name built at run time ([`PIECES`]).
/// - No code calls a test, and each test name is defined once (no second `fn` of that name, in another module or as
///   a helper, takes its calls), so a `v9_` test cannot run a `user_` or `pawnio_` test's code (W2PR-F03); and no
///   test body declares an `impl` block or a `macro_rules` macro, which are visible outside it, nor does the file name
///   the lint `non_local_definitions` (N118-SR-01).
/// - Nothing is compiled in from outside the file but the module text ([`MODULE_INCLUDE`]): no other
///   `include_str!` or `include_bytes!`, no `env!` or `option_env!` (N118-SR-03).
/// - No test runs another one in a child process of its own binary (W2S-F03): `current_exe` only in the tests of
///   [`CURRENT_EXE_TESTS`], the process arguments (`args`, `args_os` other than a method call) nowhere, and no
///   literal holds the name of a test of the file or of the test binary ([`TEST_BINARY_NAMES`]).
pub fn source_problems(source: &str) -> (Vec<String>, Vec<String>) {
    let mut names = Vec::new();
    let mut problems = Vec::new();
    let toks = match lex(source) {
        Ok(t) => t,
        Err(e) => return (names, vec![e]),
    };
    let ident = |j: usize| match toks.get(j) {
        Some((_, Tok::Ident(w))) => Some(w.as_str()),
        _ => None,
    };
    let punct = |j: usize, c: char| toks.get(j).is_some_and(|(_, t)| *t == Tok::Punct(c));
    let mut tests: Vec<Test> = Vec::new();
    let marker = Tok::Ident("test".to_owned());
    // Whether the tokens at `at` are `want` (`at` may run past either end).
    let tokens_are = |at: Option<usize>, want: &[Tok]| {
        at.and_then(|a| toks.get(a..a.checked_add(want.len())?))
            .is_some_and(|got| got.iter().map(|(_, t)| t).eq(want.iter()))
    };
    let mut i = 0;
    while i < toks.len() {
        let start = i;
        let n = toks[start].0;
        let open = if punct(start + 1, '!') {
            start + 2
        } else {
            start + 1
        };
        if !(punct(start, '#') && punct(open, '[')) {
            i += 1;
            continue;
        }
        let Some(close) = matching(&toks, open, '[', ']') else {
            problems.push(format!("line {n}: an attribute without its end"));
            break;
        };
        i = close + 1;
        let inner: Vec<&Tok> = toks[open + 1..close].iter().map(|(_, t)| t).collect();
        if inner.contains(&&Tok::Ident("path".to_owned())) {
            problems.push(format!(
                "line {n}: a test outside this file: a path attribute"
            ));
        }
        if open != start + 1 || inner != [&marker] {
            continue;
        }
        if tests.iter().any(|t| t.body.contains(&start)) {
            problems.push(format!("line {n}: a test marker inside a test"));
        }
        let mut j = close + 1;
        while punct(j, '#') && punct(j + 1, '[') {
            match matching(&toks, j + 1, '[', ']') {
                Some(c) => j = c + 1,
                None => break,
            }
        }
        let (Some("fn"), Some(name)) = (ident(j), ident(j + 1)) else {
            problems.push(format!("line {n}: a test that is not a plain fn"));
            continue;
        };
        let name = name.to_owned();
        let rest = PREFIXES.into_iter().find_map(|p| name.strip_prefix(p));
        if !rest.is_some_and(|r| {
            !r.is_empty()
                && r.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        }) {
            problems.push(format!("{name:?}: not named for the batch that may run it"));
        }
        let mut k = j + 2;
        while k < toks.len() && !punct(k, '{') && !punct(k, ';') {
            k += 1;
        }
        match punct(k, '{')
            .then(|| matching(&toks, k, '{', '}'))
            .flatten()
        {
            Some(end) => tests.push(Test {
                name: name.clone(),
                item: start..end + 1,
                body: k..end + 1,
            }),
            None => problems.push(format!("cannot tell where {name} ends")),
        }
        names.push(name);
    }
    let body_owner = |j: usize| {
        tests
            .iter()
            .find(|t| t.body.contains(&j))
            .map(|t| t.name.as_str())
    };
    let item_owner = |j: usize| {
        tests
            .iter()
            .find(|t| t.item.contains(&j))
            .map(|t| t.name.as_str())
    };
    // W2PR-F03: each test name is defined once, so that a call of that name can only be a call of the test.
    let mut defined: Vec<&str> = names.iter().map(String::as_str).collect();
    defined.sort_unstable();
    defined.dedup();
    for name in defined {
        let count = (0..toks.len())
            .filter(|&j| ident(j) == Some("fn") && ident(j + 1) == Some(name))
            .count();
        if count > 1 {
            problems.push(format!(
                "fn {name} is defined {count} times; a test name is defined once"
            ));
        }
    }
    for (j, (n, t)) in toks.iter().enumerate() {
        let after_fn = ident(j.wrapping_sub(1)) == Some("fn");
        match t {
            Tok::Ident(w) if w == "mod" && ident(j + 1).is_some() && punct(j + 2, ';') => {
                problems.push(format!("line {n}: a test outside this file: a module file"));
            }
            // N118-SR-01: an `impl` block or an exported macro declared in a test body is visible outside it, so a
            // `v9_` test could call what a `pawnio_` test declares; the lint that reports such an `impl` stays on.
            Tok::Ident(w) if (w == "impl" || w == "macro_rules") && body_owner(j).is_some() => {
                problems.push(format!(
                    "line {n}: {w} inside the test {}: what it declares is visible outside the test",
                    body_owner(j).unwrap_or_default()
                ));
            }
            Tok::Ident(w) if w == "non_local_definitions" => {
                problems.push(format!(
                    "line {n}: non_local_definitions: the lint against an impl inside a function stays on"
                ));
            }
            Tok::Ident(w) if w == "include" => {
                problems.push(format!(
                    "line {n}: a test outside this file: an included source"
                ));
            }
            // N118-SR-03: no value compiled in from outside this file, except the module text of the `user_` tests.
            Tok::Ident(w)
                if (w == "include_str" || w == "include_bytes")
                    && !tokens_are(
                        Some(j),
                        &[
                            Tok::Ident("include_bytes".to_owned()),
                            Tok::Punct('!'),
                            Tok::Punct('('),
                            Tok::Str(MODULE_INCLUDE.to_owned()),
                            Tok::Punct(')'),
                        ],
                    ) =>
            {
                problems.push(format!(
                    "line {n}: {w} other than the module text ({MODULE_INCLUDE}): a value compiled in from another \
                     file"
                ));
            }
            Tok::Ident(w) if (w == "env" || w == "option_env") && punct(j + 1, '!') => {
                problems.push(format!(
                    "line {n}: {w}!: a value compiled in from the build environment or a build script"
                ));
            }
            Tok::Ident(w) if w.starts_with("pawnio_") && !after_fn => {
                problems.push(format!(
                    "line {n}: {w} is called; a pawnio_ test runs in its batch only"
                ));
            }
            // W2PR-F03: no code calls a test (a `v9_` test would run the test's code in its own batch).
            Tok::Ident(w) if !after_fn && tests.iter().any(|t| t.name == *w) => {
                problems.push(format!(
                    "line {n}: the test {w} is called; a test runs on its own in its batch"
                ));
            }
            // W2S-F03: no test starts its own binary, except to list its tests in the planted-DLL test.
            Tok::Ident(w)
                if w == "current_exe"
                    && !body_owner(j).is_some_and(|name| CURRENT_EXE_TESTS.contains(&name)) =>
            {
                problems.push(format!(
                    "line {n}: current_exe outside {CURRENT_EXE_TESTS:?}: a test could run another test in a \
                     child process of its own binary"
                ));
            }
            Tok::Ident(w) if (w == "args" || w == "args_os") && !punct(j.wrapping_sub(1), '.') => {
                problems.push(format!(
                    "line {n}: {w}: the process arguments hold the path of the test binary"
                ));
            }
            // N4-W2P-01: `test` only in the plain marker and in `#[cfg(test)]`, so that no other form of the marker
            // (by its path, renamed, or under `cfg_attr`, which one build can turn on alone) holds a test that this
            // check does not read.
            Tok::Ident(w)
                if w == "test"
                    && !tokens_are(
                        j.checked_sub(2),
                        &[
                            Tok::Punct('#'),
                            Tok::Punct('['),
                            marker.clone(),
                            Tok::Punct(']'),
                        ],
                    )
                    && !tokens_are(
                        j.checked_sub(4),
                        &[
                            Tok::Punct('#'),
                            Tok::Punct('['),
                            Tok::Ident("cfg".to_owned()),
                            Tok::Punct('('),
                            marker.clone(),
                            Tok::Punct(')'),
                            Tok::Punct(']'),
                        ],
                    ) =>
            {
                problems.push(format!(
                    "line {n}: test outside #[test] and #[cfg(test)]: a test marker other than the plain one"
                ));
            }
            Tok::Str(value) => {
                let lower = value.to_lowercase();
                // W2S-F03: a test is selected by its name, and the staged test binary is found by its name.
                if let Some(test) = tests.iter().find(|t| lower.contains(t.name.as_str())) {
                    problems.push(format!(
                        "line {n}: a literal holds the name of the test {}; a test runs on its own in its batch",
                        test.name
                    ));
                }
                if let Some(binary) = TEST_BINARY_NAMES.iter().find(|b| lower.contains(*b)) {
                    problems.push(format!(
                        "line {n}: a literal holds the test binary's name {binary}; a test does not start the binary"
                    ));
                }
                if !PAWNIO_ONLY.iter().any(|x| lower.contains(x)) {
                    continue;
                }
                match item_owner(j) {
                    Some(name) if name.starts_with("pawnio_") => {}
                    Some(name) => problems.push(format!(
                        "line {n}: {name} names what only a pawnio_ test may name (the broker, PawnIO, a step \
                         function or the SDK probe)"
                    )),
                    None => problems.push(format!(
                        "line {n}: outside the body of a pawnio_ test, a literal names what only a pawnio_ test may \
                         name (the broker, PawnIO, a step function or the SDK probe)"
                    )),
                }
            }
            _ => {}
        }
    }
    for test in &tests {
        if test.name.starts_with("pawnio_") {
            continue;
        }
        let literals: Vec<String> = toks[test.body.clone()]
            .iter()
            .filter_map(|(_, t)| match t {
                Tok::Str(v) => Some(v.to_lowercase()),
                _ => None,
            })
            .collect();
        for (a, b) in PIECES {
            let has = |w: &str| literals.iter().any(|l| l.contains(w));
            if has(a) && has(b) {
                problems.push(format!(
                    "{}: its literals hold {a:?} and {b:?}, the words of a name that only a pawnio_ test may hold",
                    test.name
                ));
            }
        }
    }
    (names, problems)
}

/// N4-BRK-01 (BC-1190): the library is the crate's only target, so every test the staged runner can find is in
/// `src/lib.rs`, which [`source_problems`] reads: Cargo's discovery of binaries (a `src\main.rs` test binary would
/// also be named `perfy_elevated_tests-<hash>.exe`), integration tests, examples and benchmarks is off, and no target
/// table adds one. No build script runs either (`build = false`, N118-SR-03): its `cargo:rustc-env` values would reach
/// the tests through `env!`, which the source check refuses as well.
pub fn manifest_problems(manifest: &str) -> Vec<String> {
    let lines: Vec<&str> = manifest.lines().map(str::trim).collect();
    let mut problems = Vec::new();
    for key in [
        "autobins",
        "autotests",
        "autoexamples",
        "autobenches",
        "build",
    ] {
        if !lines.contains(&format!("{key} = false").as_str()) {
            problems.push(format!("Cargo.toml: {key} is not false"));
        }
    }
    for table in lines
        .iter()
        .filter(|l| l.starts_with("[[") || **l == "[lib]")
    {
        problems.push(format!("Cargo.toml: a target table {table}"));
    }
    problems
}

/// The test names of a libtest `--list --format terse` output (`tests::name: test` lines), last path segment only.
pub fn listed_tests(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .map(|path| path.rsplit("::").next().unwrap_or(path).to_owned())
        .collect()
}

/// N4-W2P-01: the tests a test binary lists differ from the tests [`source_problems`] found (a test that a layout hid
/// from the check, or that another file brought in).
pub fn list_problems(found: &[String], listed: &[String]) -> Vec<String> {
    let mut found = found.to_vec();
    let mut listed = listed.to_vec();
    found.sort();
    listed.sort();
    if found == listed {
        return Vec::new();
    }
    let only_listed: Vec<&String> = listed.iter().filter(|n| !found.contains(n)).collect();
    let only_found: Vec<&String> = found.iter().filter(|n| !listed.contains(n)).collect();
    vec![format!(
        "the test binary and the name check list different tests: only in the binary {only_listed:?}, only in the \
         source {only_found:?}"
    )]
}

/// [`source_problems`] of the crate's `src/lib.rs` text and [`manifest_problems`] of its `Cargo.toml` text.
pub fn crate_problems(source: &str, manifest: &str) -> (Vec<String>, Vec<String>) {
    let (names, mut problems) = source_problems(source);
    problems.extend(manifest_problems(manifest));
    (names, problems)
}

/// [`crate_problems`] of the crate's files in the working tree of `repo`: the names found, or the problems.
pub fn working_tree_names(repo: &Path) -> Result<Vec<String>, Vec<String>> {
    let read = |file: &str| {
        std::fs::read_to_string(repo.join(CRATE_DIR).join(file))
            .map_err(|e| vec![format!("{CRATE_DIR}/{file}: {e}")])
    };
    let (names, problems) = crate_problems(&read("src/lib.rs")?, &read("Cargo.toml")?);
    if problems.is_empty() {
        Ok(names)
    } else {
        Err(problems)
    }
}

/// [`crate_problems`] of the crate's files at the commit `head` (`git show`), as `cargo xtask stage` checks them.
pub fn committed_problems(repo: &Path, head: &str) -> Vec<String> {
    let show = |file: &str| -> Result<String, String> {
        let spec = format!("{head}:{CRATE_DIR}/{file}");
        let out = crate::gaterun::output_within(
            crate::gitcmd::git(repo).args(["show", &spec]),
            crate::gaterun::SHORT_LIMIT,
        )
        .map_err(|e| format!("git show {spec}: {e}"))?;
        if !out.status.success() {
            return Err(format!("git show {spec} failed"));
        }
        String::from_utf8(out.stdout).map_err(|_| format!("{spec} is not UTF-8"))
    };
    match (show("src/lib.rs"), show("Cargo.toml")) {
        (Ok(source), Ok(manifest)) => crate_problems(&source, &manifest).1,
        (Err(e), _) | (_, Err(e)) => vec![e],
    }
}

/// The gate's step `elevated test names`: the working tree passes [`crate_problems`], and the crate's debug test
/// binary lists exactly the tests found (N4-W2P-01). The gate runs every test binary anyway; this one is run with
/// `--list` only, non-elevated by the gate's use.
pub fn gate(repo: &Path) -> Vec<String> {
    let names = match working_tree_names(repo) {
        Ok(n) => n,
        Err(problems) => return problems,
    };
    let exes = match crate::artifacts::build_executables(&[
        "test",
        "--no-run",
        "--locked",
        "--quiet",
        "--package",
        "perfy-elevated-tests",
    ]) {
        Ok(e) => e,
        Err(e) => return vec![e],
    };
    if exes.len() != 1 {
        return vec![format!(
            "cargo reported {} test executables for perfy-elevated-tests, not one",
            exes.len()
        )];
    }
    match crate::gaterun::output_within(
        std::process::Command::new(&exes[0]).args(["--list", "--format", "terse"]),
        crate::gaterun::TOOL_LIMIT,
    ) {
        Ok(out) if out.status.success() => {
            list_problems(&names, &listed_tests(&String::from_utf8_lossy(&out.stdout)))
        }
        Ok(out) => vec![format!("the test binary's --list failed: {:?}", out.status)],
        Err(e) => vec![format!("cannot list the test binary's tests: {e}")],
    }
}

/// The paths whose changes affect a test binary: the MSI build inputs and `scripts/admin` (the `user_` tests compile
/// the module text in). A build with any of them modified is recorded as dirty.
pub const RECORD_INPUTS: [&str; 8] = [
    "crates",
    "xtask",
    "installer",
    "Cargo.toml",
    "Cargo.lock",
    ".cargo",
    "rust-toolchain.toml",
    "scripts/admin",
];

/// `target\hardening\<file name>.names.json`: the name-check record of a test binary that `cargo xtask hardening`
/// built and hashed.
pub fn record_path(repo: &Path, file_name: &str) -> PathBuf {
    repo.join("target")
        .join("hardening")
        .join(format!("{file_name}.names.json"))
}

/// Whether [`RECORD_INPUTS`] are unchanged against `HEAD` (`clean`) or not (`dirty`).
pub fn tree_state(repo: &Path) -> Result<&'static str, String> {
    let out = crate::gaterun::output_within(
        crate::gitcmd::git(repo)
            .args(["status", "--porcelain", "--"])
            .args(RECORD_INPUTS),
        crate::gaterun::SHORT_LIMIT,
    )
    .map_err(|e| format!("git status: {e}"))?;
    if !out.status.success() {
        return Err("git status failed".to_owned());
    }
    Ok(if out.stdout.is_empty() {
        "clean"
    } else {
        "dirty"
    })
}

/// The record that ties a release test binary to the source it was built from (DEC-169): its file name and SHA-256
/// (upper case), the commit and the tree state of the build, and that the name check passed on that tree.
pub fn render_record(file: &str, sha256: &str, commit: &str, tree: &str) -> Result<String, String> {
    let pairs: Vec<(String, String)> = [
        ("kind", "elevated-test-names"),
        ("file", file),
        ("sha256", sha256),
        ("commit", commit),
        ("tree", tree),
        ("names", "ok"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    crate::msirecord::render(&pairs)
}

/// The text of the record at `path`: `Ok(None)` when there is none, `Err` when it exists but cannot be read (access
/// denied, not UTF-8), which `stage` reports as such, not as a missing record (N118-SR-06).
pub fn read_record(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The tree state a record gets from the commit and tree state read before and after the build (DEC-169,
/// N118-SR-06): `clean` only when the commit is the same and both reads are clean.
pub fn record_tree(before: (&str, &str), after: (&str, &str)) -> &'static str {
    if before.0 == after.0 && before.1 == "clean" && after.1 == "clean" {
        "clean"
    } else {
        "dirty"
    }
}

/// Why `cargo xtask stage` refuses a test binary payload (empty: accepted). `record` is the [`read_record`] of its
/// [`record_path`]; `sha256` the payload's SHA-256 (upper case); `head` the current commit; `committed` the
/// [`committed_problems`] of `head`.
pub fn stage_problems(
    record: &Result<Option<String>, String>,
    sha256: &str,
    head: &str,
    committed: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = committed
        .iter()
        .map(|p| format!("the committed elevated tests fail the name check: {p}"))
        .collect();
    let text = match record {
        Ok(Some(text)) => text.as_str(),
        Ok(None) => {
            out.push(
                "no name-check record: build and hash this test binary with `cargo xtask hardening` at the \
                 current commit"
                    .to_owned(),
            );
            return out;
        }
        Err(e) => {
            out.push(format!("cannot read the name-check record: {e}"));
            return out;
        }
    };
    let pairs = match crate::msirecord::parse(text) {
        Ok(p) => p,
        Err(e) => {
            out.push(format!("unreadable name-check record: {e}"));
            return out;
        }
    };
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v.as_str())
    };
    if get("kind") != "elevated-test-names" {
        out.push(format!("not a name-check record (kind {:?})", get("kind")));
    }
    if !get("sha256").eq_ignore_ascii_case(sha256) {
        out.push(format!(
            "the name-check record is for SHA-256 {}, not for this file ({sha256})",
            get("sha256")
        ));
    }
    if get("commit") != head {
        out.push(format!(
            "the test binary was built at commit {:?}, not at the current commit {head}",
            get("commit")
        ));
    }
    if get("tree") != "clean" {
        out.push("the test binary was built from modified sources".to_owned());
    }
    if get("names") != "ok" {
        out.push(format!(
            "the name check result is {:?}, not \"ok\"",
            get("names")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `lines` joined, with placeholders that keep the fixtures readable: `@T` the test marker, `@B` the broker's
    /// name, `@C` its name in mixed case, `@P` the PawnIO folder argument, `@E` the argument in mixed case, `@Y` and
    /// `@K` the two words of the broker's name, `@Q` PawnIO, `@D` the rest of the folder argument, `@F` the prefix of
    /// a step function, `@I` the include macro, `@J` its name, and `@R` and `@S`, or `@U` and `@V`, the SDK probe's
    /// name split before or after its underscore.
    fn fixture(lines: &[&str]) -> String {
        let mut text = lines.join("\n");
        for (mark, value) in [
            ("@T", "#[test]"),
            ("@B", "perfy-broker"),
            ("@C", "Perfy-Broker"),
            ("@P", "--pawnio-dir"),
            ("@E", "--PawnIO-Dir"),
            ("@Y", "perfy"),
            ("@K", "broker"),
            ("@Q", "pawnio"),
            ("@D", "-dir"),
            ("@F", "Invoke-Perfy"),
            ("@I", "include!"),
            ("@J", "include"),
            ("@R", "rm"),
            ("@S", "_probe"),
            ("@U", "rm_"),
            ("@V", "probe"),
        ] {
            text = text.replace(mark, value);
        }
        text
    }

    /// N4-BRK-01, N4-DSR-B-02, W2PR-F03, W2S-F03 (BC-1190, BC-2800): the check refuses every layout through which a
    /// `v9_` test can name the broker, PawnIO, a step function of the module or the SDK probe (a helper or a constant
    /// outside a `pawnio_` body, a name split at run time, `format!`, a case variant, a module call, a continued
    /// string, an escape, a string line that starts with `//`, a body that rustfmt does not lay out), every way to
    /// bring in a test from another file (a module file after any visibility, the `include` macro with any delimiter
    /// or renamed, a path attribute), a call of any test, a test name defined twice, an `impl` block or a macro
    /// declared in a test body (N118-SR-01), a child run of the test binary
    /// (`current_exe`, the process arguments, a literal holding a test's or the binary's name), a marker that is not
    /// the plain one (by its path, renamed, or under `cfg_attr`, N4-W2P-01) and a test name off the three prefixes.
    /// Each case names the rule that refuses it.
    #[test]
    fn every_refused_layout_is_refused_by_its_rule() {
        let refused: [(&str, &str, &[&str]); 52] = [
            (
                "a helper before the first test, called by a v9_ test",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    fn staged_broker() -> PathBuf {",
                    "        staging().join(\"@B.exe\")",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_starts_the_broker_through_a_helper() {",
                    "        Command::new(staged_broker()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name in a literal of a v9_ test, its extension apart",
                "names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_names_the_broker_through_concat() {",
                    "        Command::new([\"@B\", \".exe\"].concat()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a helper after a pawnio_ test, called by a v9_ test",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        Command::new(\"@B.exe\").status();",
                    "    }",
                    "",
                    "    fn broker() -> &'static str {",
                    "        \"@B.exe\"",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_calls_the_helper() {",
                    "        Command::new(broker()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a constant after a pawnio_ test",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn pawnio_names_the_folder() {",
                    "        Command::new(\"x\").arg(\"@P\");",
                    "    }",
                    "",
                    "    const BROKER: &str = \"@B.exe\";",
                    "}",
                ],
            ),
            (
                "the service started in a v9_ test",
                "names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_starts_the_broker() {",
                    "        Command::new(\"@B.exe\").status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name split at run time at another point",
                "the words of a name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_splits_the_name() {",
                    "        let exe = staging().join([\"@Y\", \"-@K.exe\"].concat());",
                    "        Command::new(exe).args([[\"--@Q\", \"@D\"].concat().as_str(), \"x\"]).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name formatted at run time",
                "the words of a name",
                &[
                    "mod tests {",
                    "    const NAME: &str = concat!(\"@Y\", \"-@K.exe\");",
                    "",
                    "    @T",
                    "    fn v9_formats_the_name() {",
                    "        Command::new(format!(\"@Y-{}.exe\", \"@K\")).status();",
                    "        Command::new(NAME).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name in mixed case",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    fn staged() -> PathBuf {",
                    "        staging().join(\"bundle\").join(\"payload\").join(\"@C.exe\")",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_starts_a_case_variant() {",
                    "        Command::new(staged()).args([\"@E\", \"x\"]).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a step function of the module called from a v9_ test",
                "names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_runs_the_batch_step() {",
                    "        let (code, out) = module_call(\"$r = [ordered]@{ steps = @() }; @FPawnioBatchStep -Result $r\", &[]);",
                    "        assert_eq!(code, 0, \"{out}\");",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name in a continued string",
                "names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_continues_the_string() {",
                    "        let exe = \"@Y\\",
                    "                   -@K.exe\";",
                    "        Command::new(staging().join(exe)).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name through escapes",
                "names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_escapes_the_dash() {",
                    "        Command::new(staging().join(\"@Y\\x2d@K.exe\")).status();",
                    "        Command::new(staging().join(\"@Y\\u{2d}@K.exe\")).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the name on a string line that starts with //",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    fn name() -> String {",
                    "        let s = \"x",
                    "//@B.exe\";",
                    "        s.lines().nth(1).unwrap_or(\"\").trim_start_matches('/').to_owned()",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reads_a_slashed_line() {",
                    "        Command::new(staging().join(name())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a helper inside a pawnio_ test's unformatted layout",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    @T",
                    "    #[rustfmt::skip]",
                    "    fn pawnio_reads_the_bus() {",
                    "        let _ = 1; }",
                    "        #[rustfmt::skip]",
                    "        fn broker() -> &'static str {",
                    "            \"@B.exe\"",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_calls_the_helper() {",
                    "        Command::new(staging().join(broker())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a helper in an unformatted module",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    #[rustfmt::skip]",
                    "    mod inner {",
                    "        @T",
                    "        fn pawnio_reads_the_bus() {",
                    "            let _ = 1; }",
                    "            pub fn broker() -> &'static str {",
                    "                \"@B.exe\"",
                    "        }",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_calls_the_helper() {",
                    "        let _ = inner::broker();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a helper inside a macro invocation",
                "outside the body of a pawnio_ test",
                &[
                    "mod tests {",
                    "    macro_rules! items {",
                    "        ($($t:tt)*) => { $($t)* };",
                    "    }",
                    "",
                    "    items! {",
                    "        @T",
                    "        fn pawnio_reads_the_bus() {",
                    "            let _ = 1; }",
                    "            fn broker() -> &'static str {",
                    "                \"@B.exe\"",
                    "        }",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_calls_the_helper() {",
                    "        let _ = broker();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a test in a module file",
                "a module file",
                &["mod tests {", "    mod more;", "}"],
            ),
            (
                "a module file with a restricted visibility",
                "a module file",
                &["mod tests {", "    pub(in crate::tests) mod more;", "}"],
            ),
            (
                "a module file with another visibility",
                "a module file",
                &["mod tests {", "    pub(self) mod other;", "}"],
            ),
            (
                "a module file behind a path attribute",
                "a path attribute",
                &[
                    "mod tests {",
                    "    #[path = \"x.rs\"]",
                    "    mod more;",
                    "}",
                ],
            ),
            (
                "a test in an included file",
                "an included source",
                &["mod tests {", "    @I(\"more.rs\");", "}"],
            ),
            (
                "an include with braces and with brackets",
                "an included source",
                &[
                    "mod tests {",
                    "    @I {\"more.rs\"}",
                    "    @I[\"other.rs\"];",
                    "}",
                ],
            ),
            (
                "the include macro renamed",
                "an included source",
                &[
                    "mod tests {",
                    "    use std::@J as inc;",
                    "    inc!(\"more.rs\");",
                    "}",
                ],
            ),
            (
                "a pawnio_ test called from a v9_ test",
                "a pawnio_ test runs in its batch only",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn pawnio_reads_the_bus() {}",
                    "",
                    "    @T",
                    "    fn v9_calls_the_bus_test() {",
                    "        pawnio_reads_the_bus();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a marker by its path",
                "a test marker other than the plain one",
                &[
                    "mod tests {",
                    "    #[core::prelude::v1::test]",
                    "    fn hw_reads() {}",
                    "}",
                ],
            ),
            (
                "a marker that only a build without debug assertions turns on",
                "a test marker other than the plain one",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn user_plain() {}",
                    "",
                    "    #[cfg_attr(not(debug_assertions), test)]",
                    "    fn v9_hidden_in_the_gate_build() {",
                    "        Command::new([\"@Y\", \"-@K.exe\"].concat()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the marker renamed",
                "a test marker other than the plain one",
                &[
                    "mod tests {",
                    "    use core::prelude::v1::test as marked;",
                    "",
                    "    #[marked]",
                    "    fn v9_renamed() {}",
                    "}",
                ],
            ),
            (
                "a v9_ test that calls a user_ test, which keeps a name from the helpers (W2PR-F03 B)",
                "is called; a test runs on its own",
                &[
                    "mod tests {",
                    "    static NAME: Mutex<String> = Mutex::new(String::new());",
                    "",
                    "    @T",
                    "    fn user_keeps_a_name() {",
                    "        *NAME.lock().unwrap() = needles()[0].clone();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reads_the_kept_name() {",
                    "        user_keeps_a_name();",
                    "        let exe = format!(\"{}.exe\", NAME.lock().unwrap());",
                    "        Command::new(staging().join(exe)).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the SDK tool's name split before its underscore",
                "the words of a name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_starts_the_sdk_tool_by_a_split_name() {",
                    "        let exe = [\"@R\", \"@S.exe\"].concat();",
                    "        Command::new(staging().join(exe)).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the SDK tool's name split after its underscore",
                "the words of a name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_starts_the_sdk_tool_by_another_split() {",
                    "        let exe = [\"@U\", \"@V.exe\"].concat();",
                    "        Command::new(staging().join(exe)).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a mixed-case name",
                "not named for the batch",
                &["mod tests {", "    @T", "    fn v9_Upper() {}", "}"],
            ),
            (
                "another prefix",
                "not named for the batch",
                &["mod tests {", "    @T", "    fn hw_reads_a_bus() {}", "}"],
            ),
            (
                "a test defined twice, in two modules (W2PR-F03)",
                "fn user_keeps_a_name is defined 2 times",
                &[
                    "mod tests {",
                    "    mod early {",
                    "        @T",
                    "        fn user_keeps_a_name() {}",
                    "    }",
                    "",
                    "    @T",
                    "    fn user_keeps_a_name() {}",
                    "}",
                ],
            ),
            (
                "a helper with the name of a test, which takes its calls (W2PR-F03 A)",
                "fn user_keeps_a_name is defined 2 times",
                &[
                    "mod tests {",
                    "    mod early {",
                    "        pub fn user_keeps_a_name() -> String {",
                    "            String::new()",
                    "        }",
                    "    }",
                    "",
                    "    @T",
                    "    fn user_keeps_a_name() {}",
                    "}",
                ],
            ),
            (
                "a v9_ test that starts its own binary (W2S-F03 C)",
                "current_exe outside",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_runs_itself() {",
                    "        Command::new(std::env::current_exe().unwrap()).arg(\"--list\").status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a constant that holds a test name, a libtest filter (W2S-F03 C)",
                "a literal holds the name of the test user_prints_a_name",
                &[
                    "mod tests {",
                    "    const FILTER: &str = \"tests::user_prints_a_name\";",
                    "",
                    "    @T",
                    "    fn user_prints_a_name() {}",
                    "}",
                ],
            ),
            (
                "a child run of a user_ test by name, its output read (W2S-F03 C, measured 2026-11-03)",
                "a literal holds the name of the test user_prints_a_name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn user_prints_a_name() {",
                    "        println!(\"{}\", String::new());",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reads_a_child_run() {",
                    "        let out = Command::new(std::env::current_exe().unwrap())",
                    "            .args([\"--exact\", \"tests::user_prints_a_name\", \"--nocapture\"])",
                    "            .output();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the own binary's path in a helper outside any test",
                "current_exe outside",
                &[
                    "mod tests {",
                    "    fn me() -> PathBuf {",
                    "        std::env::current_exe().unwrap()",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_runs_me() {",
                    "        Command::new(me()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the own binary's path from the process arguments",
                "the process arguments",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_runs_argv0() {",
                    "        Command::new(std::env::args().next().unwrap()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the process arguments imported",
                "the process arguments",
                &[
                    "mod tests {",
                    "    use std::env::args_os;",
                    "",
                    "    @T",
                    "    fn v9_runs_argv0() {",
                    "        Command::new(args_os().next().unwrap()).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the staged test binary found by its name in the payload folder",
                "the test binary's name perfy_elevated_tests",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_finds_the_binary() {",
                    "        for e in std::fs::read_dir(staging().join(\"bundle\").join(\"payload\")).unwrap() {",
                    "            let p = e.unwrap().path();",
                    "            if p.to_string_lossy().contains(\"perfy_elevated_tests-\") {",
                    "                Command::new(p).status();",
                    "            }",
                    "        }",
                    "    }",
                    "}",
                ],
            ),
            (
                "a libtest filter that selects the pawnio_ tests",
                "names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_filters_the_bus_tests() {",
                    "        Command::new(staging().join(\"copy.exe\")).args([\"@Q\", \"--include-ignored\"]).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the broker named in an attribute of a v9_ test",
                "v9_ignored names what only a pawnio_ test may name",
                &[
                    "mod tests {",
                    "    @T",
                    "    #[ignore = \"@B\"]",
                    "    fn v9_ignored() {}",
                    "}",
                ],
            ),
            // N118-SR-01 (security review of 118, fixtures 01-04, 12 and 13, measured 2026-11-03: none refused by
            // this check before, nor by the crate's former check).
            (
                "an inherent impl in a pawnio_ test body, its method called by a v9_ test (SR-01 01)",
                "impl inside the test pawnio_starts_the_broker",
                &[
                    "mod tests {",
                    "    struct Names;",
                    "",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        impl Names {",
                    "            fn exe() -> &'static str {",
                    "                \"@B.exe\"",
                    "            }",
                    "        }",
                    "        let _ = Command::new(staging().join(Names::exe())).status();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reaches_the_broker_through_an_impl() {",
                    "        let _ = Command::new(staging().join(Names::exe())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "a trait impl in a pawnio_ test body (SR-01 02)",
                "impl inside the test pawnio_starts_the_broker",
                &[
                    "mod tests {",
                    "    trait Named {",
                    "        fn name() -> &'static str;",
                    "    }",
                    "",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        impl Named for () {",
                    "            fn name() -> &'static str {",
                    "                \"@B.exe\"",
                    "            }",
                    "        }",
                    "        let _ = Command::new(staging().join(<() as Named>::name())).status();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reaches_the_broker_through_a_trait_impl() {",
                    "        let _ = Command::new(staging().join(<() as Named>::name())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "an associated constant in a pawnio_ test body (SR-01 03)",
                "impl inside the test pawnio_starts_the_broker",
                &[
                    "mod tests {",
                    "    struct Names;",
                    "",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        impl Names {",
                    "            const EXE: &'static str = \"@B.exe\";",
                    "        }",
                    "        let _ = Command::new(staging().join(Names::EXE)).status();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reaches_the_broker_through_an_impl_const() {",
                    "        let _ = Command::new(staging().join(Names::EXE)).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "an exported macro in a pawnio_ test body (SR-01 04)",
                "macro_rules inside the test pawnio_starts_the_broker",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        #[macro_export]",
                    "        macro_rules! broker_exe {",
                    "            () => {",
                    "                \"@B.exe\"",
                    "            };",
                    "        }",
                    "        let _ = Command::new(staging().join(broker_exe!())).status();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reaches_the_broker_through_an_exported_macro() {",
                    "        let _ = Command::new(staging().join(crate::broker_exe!())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "an impl in a pawnio_ test body with its lint allowed, which passes clippy (SR-01 12)",
                "non_local_definitions: the lint",
                &[
                    "mod tests {",
                    "    struct Names;",
                    "",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        #[allow(non_local_definitions)]",
                    "        impl Names {",
                    "            fn exe() -> &'static str {",
                    "                \"@B.exe\"",
                    "            }",
                    "        }",
                    "        let _ = Command::new(staging().join(Names::exe())).status();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reaches_the_broker_through_an_impl() {",
                    "        let _ = Command::new(staging().join(Names::exe())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "an associated constant with the lint allowed (SR-01 13)",
                "impl inside the test pawnio_starts_the_broker",
                &[
                    "mod tests {",
                    "    struct Names;",
                    "",
                    "    @T",
                    "    fn pawnio_starts_the_broker() {",
                    "        #[allow(non_local_definitions)]",
                    "        impl Names {",
                    "            const EXE: &'static str = \"@B.exe\";",
                    "        }",
                    "        let _ = Command::new(staging().join(Names::EXE)).status();",
                    "    }",
                    "",
                    "    @T",
                    "    fn v9_reaches_the_broker_through_an_impl_const() {",
                    "        let _ = Command::new(staging().join(Names::EXE)).status();",
                    "    }",
                    "}",
                ],
            ),
            // N118-SR-03: values compiled in from outside the file (fixtures 09 and 14 of the review).
            (
                "a name read from an included text file (SR-03 09)",
                "include_str other than the module text",
                &[
                    "mod tests {",
                    "    const NAMES: &str = include_str!(\"names.txt\");",
                    "",
                    "    @T",
                    "    fn v9_reads_a_name_from_a_file() {",
                    "        let _ = Command::new(staging().join(NAMES.trim())).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "another file compiled in as bytes",
                "include_bytes other than the module text",
                &[
                    "mod tests {",
                    "    const DATA: &[u8] = include_bytes!(\"../../perfy-broker/src/main.rs\");",
                    "}",
                ],
            ),
            (
                "a name set by a build script (SR-03 14)",
                "env!: a value compiled in",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_reads_a_compiled_in_name() {",
                    "        let _ = Command::new(staging().join(env!(\"SR118_EXE\"))).status();",
                    "    }",
                    "}",
                ],
            ),
            (
                "the crate name from the build environment",
                "option_env!: a value compiled in",
                &[
                    "mod tests {",
                    "    @T",
                    "    fn v9_reads_the_crate_name() {",
                    "        let _ = option_env!(\"CARGO_CRATE_NAME\");",
                    "    }",
                    "}",
                ],
            ),
        ];
        for (case, rule, lines) in refused {
            let (names, problems) = source_problems(&fixture(lines));
            assert!(
                problems.iter().any(|p| p.contains(rule)),
                "{case}: not refused for {rule:?}; tests {names:?}, problems {problems:?}"
            );
        }
    }

    /// An unterminated literal is the one problem reported, with its line.
    #[test]
    fn an_unterminated_string_is_reported_alone() {
        let (names, problems) =
            source_problems(&fixture(&["mod tests {", "    let s = \"open", "}"]));
        assert!(
            names.is_empty() && problems == ["line 2: an unterminated string"],
            "{problems:?}"
        );
    }

    /// The check accepts a `pawnio_` test that names the broker in its own body and attributes, a marker on the
    /// line of its `fn`, comments that name the broker, the module text compiled in, a method call named `args`, and
    /// `current_exe` in the planted-DLL test, and returns the test names in source order.
    #[test]
    fn the_accepted_layouts_pass_with_their_names() {
        let (names, problems) = source_problems(&fixture(&[
            "//! @B is started by a pawnio_ test only.",
            "mod tests {",
            "    fn staging() -> PathBuf {",
            "        PathBuf::new() // not @B",
            "    }",
            "",
            "    /* @P, @B */",
            "    const MODULE: &[u8] = include_bytes!(\"../../../scripts/admin/PerfyAdmin.psm1\");",
            "",
            "    @T",
            "    #[ignore = \"a PawnIO batch only\"]",
            "    fn pawnio_starts_the_broker() {",
            "        let broker = staging().join(\"@B.exe\");",
            "        Command::new(broker).arg(\"@P\").status();",
            "    }",
            "",
            "    @T fn v9_reads_the_staging_folder() {",
            "        staging();",
            "        let c = '\"';",
            "        let r = r#\"a \"quoted\" text\"#;",
            "    }",
            "",
            "    @T",
            "    fn v9_planted_dll_next_to_a_staged_exe_is_not_loaded() {",
            "        let exe = staging().join(\"copy.exe\");",
            "        std::fs::copy(std::env::current_exe().expect(\"exe\"), &exe).expect(\"copy\");",
            "        Command::new(&exe).args([\"--list\"]).status();",
            "    }",
            "}",
        ]));
        assert_eq!(
            (names, problems),
            (
                vec![
                    "pawnio_starts_the_broker".to_owned(),
                    "v9_reads_the_staging_folder".to_owned(),
                    "v9_planted_dll_next_to_a_staged_exe_is_not_loaded".to_owned(),
                ],
                Vec::<String>::new()
            )
        );
    }

    const SHA: &str = "6F54A50E870498AEDE2AECF373A6D79FD18F6E46F6B381E5A32879B80C0D8B43";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// DEC-169: `cargo xtask stage` accepts a test binary only with the record of its build, for its SHA-256, from the
    /// current commit and a clean tree, and only when the committed source passes the check; each departure from that
    /// is refused, alone.
    #[test]
    fn the_name_check_record_ties_a_staged_binary_to_its_checked_build() {
        let record = |sha: &str, commit: &str, tree: &str| {
            render_record(
                "perfy_elevated_tests-0123456789abcdef.exe",
                sha,
                commit,
                tree,
            )
            .expect("plain fields")
        };
        let good = record(SHA, HEAD, "clean");
        assert_eq!(
            stage_problems(&Ok(Some(good.clone())), SHA, HEAD, &[]),
            Vec::<String>::new()
        );
        let other_sha = SHA.replace('6', "7");
        let failing = ["line 1: a test marker inside a test".to_owned()];
        type Record = Result<Option<String>, String>;
        let some = |text: String| -> Record { Ok(Some(text)) };
        let refused: [(&str, Record, &[String]); 7] = [
            ("no record", Ok(None), &[]),
            (
                "a record file that cannot be read",
                Err("access denied".to_owned()),
                &[],
            ),
            (
                "another file's record",
                some(record(&other_sha, HEAD, "clean")),
                &[],
            ),
            ("another commit", some(record(SHA, "fedcba", "clean")), &[]),
            ("modified sources", some(record(SHA, HEAD, "dirty")), &[]),
            (
                "an unparseable record",
                some("not a record".to_owned()),
                &[],
            ),
            (
                "a committed source that fails",
                some(good.clone()),
                &failing,
            ),
        ];
        let counts: Vec<(&str, usize)> = refused
            .iter()
            .map(|(case, text, committed)| {
                (*case, stage_problems(text, SHA, HEAD, committed).len())
            })
            .collect();
        assert_eq!(
            counts,
            refused
                .iter()
                .map(|(case, _, _)| (*case, 1))
                .collect::<Vec<_>>()
        );
    }

    /// N118-SR-06: a record is `clean` only when the commit is the same before and after the build and both tree
    /// reads are clean; a changed commit, or a dirty read on either side, gives `dirty`.
    #[test]
    fn a_record_is_clean_only_for_one_commit_and_two_clean_reads() {
        let found = [
            record_tree(("a", "clean"), ("a", "clean")),
            record_tree(("a", "clean"), ("b", "clean")),
            record_tree(("a", "dirty"), ("a", "clean")),
            record_tree(("a", "clean"), ("a", "dirty")),
        ];
        assert_eq!(found, ["clean", "dirty", "dirty", "dirty"]);
    }

    /// N118-SR-06: a missing record file is `None`, an existing one its text, and one that cannot be read as text an
    /// error (here a file that is not UTF-8), not a missing record.
    #[test]
    fn a_record_that_cannot_be_read_is_not_a_missing_one() {
        let dir = std::env::temp_dir().join(format!("perfy-xtask-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp folder");
        let (missing, text, binary) = (
            dir.join("none.json"),
            dir.join("t.json"),
            dir.join("b.json"),
        );
        std::fs::write(&text, "{\n}\n").expect("write");
        std::fs::write(&binary, [0xFFu8, 0xFE, 0x00]).expect("write");
        let found = (
            read_record(&missing),
            read_record(&text),
            read_record(&binary).is_err(),
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, (Ok(None), Ok(Some("{\n}\n".to_owned())), true));
    }

    /// The crate's working tree passes the check, and the names include an elevated test of each batch kind.
    #[test]
    fn the_elevated_test_crate_passes_the_check() {
        let names = working_tree_names(&crate::repo_root()).unwrap_or_else(|p| panic!("{p:#?}"));
        for expected in [
            "v9_planted_dll_next_to_a_staged_exe_is_not_loaded",
            "user_base64_matches_rfc_4648",
            "pawnio_intel_msr_is_never_loaded_without_its_pin",
        ] {
            assert!(names.iter().any(|n| n == expected), "{expected}: {names:?}");
        }
    }

    const MANIFEST: &str = "[package]\nname = \"x\"\nautobins = false\nautotests = false\nautoexamples = false\n\
                            autobenches = false\nbuild = false\n\n[dependencies]\n";

    /// N4-BRK-01: a manifest that turns Cargo's target discovery off and adds no target table passes.
    #[test]
    fn a_library_only_manifest_passes() {
        assert_eq!(manifest_problems(MANIFEST), Vec::<String>::new());
    }

    /// N4-BRK-01, N118-SR-03: target discovery left on, a target table, or a build script (`build` not false, which
    /// lets Cargo pick up a `build.rs`) is refused.
    #[test]
    fn a_manifest_with_another_target_or_a_build_script_is_refused() {
        let discovery = MANIFEST.replace("autotests = false\n", "");
        let table = format!("{MANIFEST}\n[[bin]]\nname = \"y\"\n");
        let lib = format!("{MANIFEST}\n[lib]\npath = \"src/other.rs\"\n");
        let build_rs = MANIFEST.replace("build = false\n", "");
        let named = MANIFEST.replace("build = false\n", "build = \"gen.rs\"\n");
        let found: Vec<usize> = [discovery, table, lib, build_rs, named]
            .iter()
            .map(|m| manifest_problems(m).len())
            .collect();
        assert_eq!(found, [1, 1, 1, 1, 1]);
    }

    /// The names of a terse libtest list are its tests' last path segments; benchmarks and other lines are left out.
    #[test]
    fn a_terse_list_gives_the_test_names() {
        let stdout = "tests::v9_a: test\ntests::inner::user_b: test\ntests::c: bench\n\n";
        assert_eq!(listed_tests(stdout), ["v9_a", "user_b"]);
    }

    /// N4-W2P-01: the binary's list must equal the source's, in any order; a test only one side holds is named.
    #[test]
    fn the_binary_list_must_equal_the_source_list() {
        let found = ["v9_a".to_owned(), "user_b".to_owned()];
        let same = ["user_b".to_owned(), "v9_a".to_owned()];
        let extra = [
            "user_b".to_owned(),
            "v9_a".to_owned(),
            "v9_hidden".to_owned(),
        ];
        assert!(list_problems(&found, &same).is_empty());
        let problems = list_problems(&found, &extra);
        assert!(
            problems.len() == 1 && problems[0].contains("only in the binary [\"v9_hidden\"]"),
            "{problems:?}"
        );
    }
}
