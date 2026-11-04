//! Test support of the source scans (BC-2402): a Rust source without its `#[cfg(test)]` items, each left out up
//! to its own end, so the production code after a test item is scanned; and, this copy's addition, a source with its
//! comments (and the text of its literals) blanked ([`blanked`]). Used by `vendor_calls_tests` (only the listed ADLX
//! and ADL entry points are named, BC-2630). Each crate with a source scan has its own copy (the same as
//! `perfy-agent`'s apart from [`blanked`]; `perfy-collector`'s `tests/process_creation.rs` has its own variant);
//! nothing is shared across crates.

/// The attribute whose item is left out.
const MARKER: &str = "#[cfg(test)]";

/// The keywords that start an item or a statement: after one, a `,` at the item's level is inside its generics
/// (`-> Result<A, B>`), not the end of a field, a variant or a match arm.
const ITEM_KEYWORDS: [&str; 13] = [
    "fn",
    "impl",
    "struct",
    "enum",
    "union",
    "trait",
    "type",
    "mod",
    "const",
    "static",
    "use",
    "let",
    "macro_rules",
];

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `text` starts at `s[i]`.
fn at(s: &[char], i: usize, text: &str) -> bool {
    text.chars()
        .enumerate()
        .all(|(k, c)| s.get(i + k) == Some(&c))
}

/// The end of the comment that starts at `i`, if one does: `//` up to the line break, or a nested `/* */`.
fn comment_end(s: &[char], i: usize) -> Option<usize> {
    if at(s, i, "//") {
        return Some((i..s.len()).find(|&j| s[j] == '\n').unwrap_or(s.len()));
    }
    if !at(s, i, "/*") {
        return None;
    }
    let (mut j, mut depth) = (i + 2, 1usize);
    while j < s.len() {
        if at(s, j, "/*") {
            depth += 1;
            j += 2;
        } else if at(s, j, "*/") {
            depth -= 1;
            j += 2;
            if depth == 0 {
                return Some(j);
            }
        } else {
            j += 1;
        }
    }
    Some(s.len())
}

/// The end of a string whose text starts at `from` (after its opening quote), escapes included.
fn string_end(s: &[char], from: usize) -> usize {
    let mut k = from;
    while k < s.len() {
        match s[k] {
            '\\' => k += 2,
            '"' => return k + 1,
            _ => k += 1,
        }
    }
    s.len()
}

/// The end of the literal that starts at `i`, if one does: `"..."`, `b"..."`, `c"..."`, raw strings with any
/// number of `#`, and character literals (`'{'`, `'\n'`); a lifetime or a label (`'a`) is no literal.
fn literal_end(s: &[char], i: usize) -> Option<usize> {
    let c = *s.get(i)?;
    if c == '\'' {
        if s.get(i + 1) == Some(&'\\') {
            let close = (i + 3..s.len()).find(|&j| s[j] == '\'');
            return Some(close.map_or(s.len(), |j| j + 1));
        }
        return (s.get(i + 2) == Some(&'\'')).then_some(i + 3);
    }
    if c == '"' {
        return Some(string_end(s, i + 1));
    }
    let after_name = i > 0 && is_ident(s[i - 1]);
    if after_name || !matches!(c, 'r' | 'b' | 'c') {
        return None;
    }
    let mut j = i;
    if c != 'r' {
        j += 1;
        if s.get(j) == Some(&'"') {
            return Some(string_end(s, j + 1));
        }
        if s.get(j) != Some(&'r') {
            return None;
        }
    }
    let hashes = s[j + 1..].iter().take_while(|h| **h == '#').count();
    if s.get(j + 1 + hashes) != Some(&'"') {
        return None;
    }
    let close = format!("\"{}", "#".repeat(hashes));
    let end = (j + 2 + hashes..s.len()).find(|&k| at(s, k, &close));
    Some(end.map_or(s.len(), |k| k + close.len()))
}

/// The end of the comment or literal at `i`: a token that cannot hold a bracket or a marker.
fn atom_end(s: &[char], i: usize) -> Option<usize> {
    comment_end(s, i).or_else(|| literal_end(s, i))
}

/// The end of the bracket group that opens at `i` (after its matching close).
fn group_end(s: &[char], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < s.len() {
        if let Some(end) = atom_end(s, i) {
            i = end;
            continue;
        }
        match s[i] {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    s.len()
}

/// The end of the item after a `#[cfg(test)]` that ends at `i`: the attributes that follow it, then the item up to
/// the `;` at its own level, the `}` that closes its first block (with a `;` right after it, as in `};`), or the
/// `,` that ends a field, a variant or a match arm. A bracket that closes the enclosing block ends it too, and is
/// kept. Where this ends too early, test code is scanned: a false positive, never a missed production line.
fn test_item_end(s: &[char], mut i: usize) -> usize {
    loop {
        while i < s.len() && s[i].is_whitespace() {
            i += 1;
        }
        if let Some(end) = comment_end(s, i) {
            i = end;
        } else if at(s, i, "#[") {
            i = group_end(s, i + 1);
        } else {
            break;
        }
    }
    let (mut depth, mut item) = (0usize, false);
    while i < s.len() {
        if let Some(end) = atom_end(s, i) {
            i = end;
            continue;
        }
        if depth == 0 && is_ident(s[i]) && (i == 0 || !is_ident(s[i - 1])) {
            let end = (i..s.len()).find(|&k| !is_ident(s[k])).unwrap_or(s.len());
            let word: String = s[i..end].iter().collect();
            item |= ITEM_KEYWORDS.contains(&word.as_str());
            i = end;
            continue;
        }
        match s[i] {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => return i,
            ')' | ']' => depth -= 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return if s.get(i + 1) == Some(&';') {
                        i + 2
                    } else {
                        i + 1
                    };
                }
            }
            ';' if depth == 0 => return i + 1,
            ',' if depth == 0 && !item => return i + 1,
            _ => {}
        }
        i += 1;
    }
    s.len()
}

/// `src` with every `#[cfg(test)]` item (its attributes included) replaced by its line breaks, so line numbers
/// stay; comments and literals are kept, and a marker inside one is no marker.
pub fn without_test_items(src: &str) -> String {
    let s: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < s.len() {
        if let Some(end) = atom_end(&s, i) {
            out.extend(&s[i..end]);
            i = end;
        } else if at(&s, i, MARKER) {
            let end = test_item_end(&s, i + MARKER.len());
            out.extend(s[i..end].iter().filter(|c| **c == '\n'));
            i = end;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// `src` with every comment blanked and, when `literals`, the text of every literal too (quotes and prefixes
/// included; line breaks kept, one blank per character), so a name in a doc comment, a message or a test's sample
/// text is no call. With `literals` false the literals stay as written (a `c"..."` export name is read from them).
pub fn blanked(src: &str, literals: bool) -> String {
    let s: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < s.len() {
        let (end, blank) = match comment_end(&s, i) {
            Some(end) => (Some(end), true),
            None => (literal_end(&s, i), literals),
        };
        let Some(end) = end else {
            out.push(s[i]);
            i += 1;
            continue;
        };
        if blank {
            out.extend(
                s[i..end]
                    .iter()
                    .map(|c| if *c == '\n' { '\n' } else { ' ' }),
            );
        } else {
            out.extend(&s[i..end]);
        }
        i = end;
    }
    out
}

/// BC-2402: the production code after each form of test item is kept, and the line count stays: a one-line braced
/// item, items closed by `];` and `};`, a multi-line attribute before `mod t;`, a block whose literals and comments
/// hold braces, a function whose generics hold a `,`, an indented item and a match arm.
#[test]
fn test_items_are_left_out_up_to_their_own_end() {
    let production = "fn p() { after(); }\n";
    let forms = [
        "#[cfg(test)]\nfn t() {}\n",
        "#[cfg(test)]\nimpl A for B {}\n",
        "#[cfg(test)]\nconst T: [&str; 2] = [\n    \"a\",\n    \"b\",\n];\n",
        "#[cfg(test)]\nstatic S: S = S {\n    a: 1,\n};\n",
        "#[cfg(test)]\n#[allow(\n    clippy::unwrap_used,\n    clippy::indexing_slicing\n)]\nmod t;\n",
        "#[cfg(test)]\nmod tests {\n    const A: &str = \"}\";\n    const B: &str = r#\"}\"#;\n    // }\n    \
         fn t() {\n        let c = '{';\n        in_test();\n    }\n}\n",
        "#[cfg(test)]\npub(crate) fn t(a: u8) -> Result<Rows, String> {\n    in_test()\n}\n",
    ];
    for form in forms {
        let src = format!("{form}{production}");
        let blank = "\n".repeat(form.lines().count());
        assert_eq!(
            without_test_items(&src),
            format!("{blank}{production}"),
            "{form}"
        );
    }
    let nested = "impl A {\n    #[cfg(test)]\n    fn t() {}\n    fn p() {}\n}\nfn m(x: u8) {\n    match x {\n        \
                  #[cfg(test)]\n        0 => in_test(),\n        _ => after(),\n    }\n}\n";
    assert_eq!(
        without_test_items(nested),
        "impl A {\n    \n\n    fn p() {}\n}\nfn m(x: u8) {\n    match x {\n        \n\n        \
         _ => after(),\n    }\n}\n"
    );
    let marked = "// #[cfg(test)]\nconst M: &str = \"#[cfg(test)]\";\nfn p() {}\n";
    assert_eq!(
        without_test_items(marked),
        marked,
        "a marker in a comment or a literal"
    );
}

/// [`blanked`]: comments always, literal texts on request; the code around them and the line count stay.
#[test]
fn comments_and_literal_texts_are_blanked() {
    let src = "let a = (vt.Get)(x); // (vt.Set)(x)\n/* vt.Reset\n */ let b = c\"ADL2_X\";\nlet c = '{';\n\
               fn f<'a>() {}\n";
    let code = blanked(src, true);
    assert_eq!(code.lines().count(), src.lines().count());
    assert!(
        code.contains("(vt.Get)(x);") && code.contains("fn f<'a>() {}"),
        "{code}"
    );
    for gone in ["vt.Set", "vt.Reset", "ADL2_X", "'{'"] {
        assert!(!code.contains(gone), "{gone}: {code}");
    }
    let named = blanked(src, false);
    assert!(
        named.contains("c\"ADL2_X\"") && named.contains("'{'"),
        "{named}"
    );
    assert!(
        !named.contains("vt.Set") && !named.contains("vt.Reset"),
        "{named}"
    );
}
