//! SG4-F15: the collector creates no process except the PresentMon child, through
//! `perfy_win::helper::spawn_with_output`, whose handle list keeps the child's pipe ends out of every other process.
//! Those write ends are inheritable from `CreatePipe` until `CreateProcessW` returns; a `std::process::Command` or
//! another `CreateProcessW` on another collector thread meanwhile would inherit them, and `stop_child` would then
//! wait without end in the reader join.
//!
//! The scan reads the production text of every first-party crate the collector links (from the crates'
//! `Cargo.toml` files): comments, `_tests.rs` files and `#[cfg(test)]` items are left out, each item up to its own
//! end (BC-2402, N3-SG5R-07), and whitespace is collapsed, so a call split over lines is seen whole (N3-SG5R-08).
//! String literals stay in the text: a name in a string is a false positive, which fails loudly. `perfy-broker`'s
//! `broker::tests` does the same for the broker (SG3B-F09).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The crates linked into `perfy-collector.exe` that may call process creation; `perfy-win` defines it
/// (helper.rs) and is checked apart. [`linked_crates`] must find exactly these and `perfy-win`.
const CRATES: [&str; 8] = [
    "perfy-collector",
    "perfy-collect",
    "perfy-store",
    "perfy-ipc",
    "perfy-analyze",
    "perfy-model",
    "perfy-wire",
    "perfy-replay",
];

/// Process creation, found anywhere in the production text: std's `Command`, and the Win32, native and shell
/// calls (`CreateProcess*`, `NtCreateProcess*`, `NtCreateUserProcess`, `RtlCreateUserProcess`, `ShellExecute*`,
/// `WinExec`).
const FORBIDDEN: [&str; 6] = [
    "process::Command",
    "Command::new(",
    "CreateProcess",
    "CreateUserProcess",
    "ShellExecute",
    "WinExec",
];

/// The C runtime's process functions (`system`, `popen`, the `spawn` and `exec` families), found at the start of
/// a name.
const FORBIDDEN_CRT: [&str; 7] = [
    "_wsystem", "_popen", "_wpopen", "_spawn", "_wspawn", "_exec", "_wexec",
];

/// `perfy_win::helper`'s spawn functions: only `perfy-collect/src/frametiming/child.rs` may name one, and only
/// `spawn_with_output`, once.
const SPAWNS: [&str; 4] = ["spawn", "spawn_in", "spawn_piped", "spawn_with_output"];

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

/// Comments, literals, then the character itself: the end of the token at `i` that cannot hold a bracket.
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

/// The end of the item after a `#[cfg(test)]` that ends at `i`: the attributes that follow it, then the item up to
/// the `;` at its own level, the `}` that closes its first block, or the `,` that ends a field, a variant or a match
/// arm (N3-SG5R-07). A bracket that closes the enclosing block ends it too, and is kept. Where this ends too
/// early, test code is scanned: a false positive, never a missed production line.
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
                    return i + 1;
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

/// The production text of a source file: comments and the items marked `#[cfg(test)]` are left out; literals
/// are kept.
fn production_text(src: &str) -> String {
    let s: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < s.len() {
        if let Some(end) = comment_end(&s, i) {
            out.push(' ');
            i = end;
        } else if let Some(end) = literal_end(&s, i) {
            out.extend(&s[i..end]);
            i = end;
        } else if at(&s, i, "#[cfg(test)]") {
            out.push('\n');
            i = test_item_end(&s, i + "#[cfg(test)]".len());
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// Whitespace collapsed: a single space between two names, nothing elsewhere, so `Command\n    ::new(` reads
/// `Command::new(`.
fn flatten(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && is_ident(c) && out.chars().next_back().is_some_and(is_ident) {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    out
}

/// The flattened production text of a source file.
fn production(src: &str) -> String {
    flatten(&production_text(src))
}

/// Where the name at `at` starts and ends (the whole word around a match).
fn word_begin(flat: &str, at: usize) -> usize {
    flat[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()
        .map_or(at, |(k, _)| k)
}

fn word_end(flat: &str, end: usize) -> usize {
    flat[end..]
        .char_indices()
        .find(|(_, c)| !is_ident(*c))
        .map_or(flat.len(), |(k, _)| end + k)
}

/// The text from `start` to the next `;`, at most 60 characters: what a finding shows.
fn context(flat: &str, start: usize) -> String {
    flat[start..]
        .chars()
        .take_while(|c| *c != ';')
        .take(60)
        .collect()
}

/// The text of a `{` group whose inside starts `rest`, up to its matching `}`.
fn group_inner(rest: &str) -> &str {
    let mut depth = 1usize;
    for (k, c) in rest.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..k];
                }
            }
            _ => {}
        }
    }
    rest
}

/// The items of a `use` list, split at its top-level commas.
fn list_items(list: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let (mut depth, mut from) = (0usize, 0);
    for (k, c) in list.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(list[from..k].trim());
                from = k + 1;
            }
            _ => {}
        }
    }
    items.push(list[from..].trim());
    items.retain(|i| !i.is_empty());
    items
}

fn first_name(text: &str) -> &str {
    let end = text.find(|c: char| !is_ident(c)).unwrap_or(text.len());
    &text[..end]
}

/// The process creations in a flattened production text, each shown with its context: a [`FORBIDDEN`] name (the
/// whole names in `allowed` excepted), a [`FORBIDDEN_CRT`] name, std's `Command` imported in a list (renamed or
/// not: `use std::process::{Command as Cmd}`), and `perfy_win::helper` renamed or glob-imported, which would hide
/// its spawn functions from [`helper_spawns`].
fn creations(flat: &str, allowed: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for pattern in FORBIDDEN {
        for (at, _) in flat.match_indices(pattern) {
            let begin = word_begin(flat, at);
            let mut end = at + pattern.len();
            if pattern.ends_with(is_ident) {
                end = word_end(flat, end);
            }
            if !allowed.contains(&&flat[begin..end]) {
                out.push(context(flat, begin));
            }
        }
    }
    for pattern in FORBIDDEN_CRT {
        for (at, _) in flat.match_indices(pattern) {
            if word_begin(flat, at) == at {
                out.push(context(flat, at));
            }
        }
    }
    for (at, _) in flat.match_indices("process::{") {
        let items = list_items(group_inner(&flat[at + "process::{".len()..]));
        if items
            .iter()
            .any(|i| *i == "Command" || i.starts_with("Command as "))
        {
            out.push(context(flat, at));
        }
    }
    for (at, _) in flat.match_indices("helper") {
        let rest = &flat[at + "helper".len()..];
        let renamed = rest.starts_with(" as ")
            || rest.starts_with("::*")
            || rest.strip_prefix("::{").is_some_and(|list| {
                list_items(group_inner(list))
                    .iter()
                    .any(|i| *i == "*" || i.starts_with("self as "))
            });
        if renamed && word_begin(flat, at) == at {
            out.push(context(flat, at));
        }
    }
    out
}

/// The `perfy_win::helper` spawn functions ([`SPAWNS`]) that a flattened production text names through the
/// module, in a path or an import list (`helper::spawn_in(`, `use perfy_win::helper::{spawn, Job}`).
fn helper_spawns(flat: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, _) in flat.match_indices("helper::") {
        if word_begin(flat, at) != at {
            continue;
        }
        let rest = &flat[at + "helper::".len()..];
        let names = match rest.strip_prefix('{') {
            Some(list) => list_items(group_inner(list))
                .into_iter()
                .map(first_name)
                .collect(),
            None => vec![first_name(rest)],
        };
        out.extend(
            names
                .into_iter()
                .filter(|n| SPAWNS.contains(n))
                .map(str::to_owned),
        );
    }
    out
}

/// The `.rs` files under `dir`, test files left out.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if path.is_dir() {
            sources(&path, out);
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn crates_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates folder")
        .to_path_buf()
}

/// The first-party crates that `perfy-collector` links: its `path` dependencies and theirs, from the dependency
/// sections of the crates' `Cargo.toml` files (dev- and build-dependencies left out; N3-SG5R-09).
fn linked_crates(root: &Path) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = vec!["perfy-collector".to_owned()];
    while let Some(name) = queue.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let mut linked = false;
        for line in read(&root.join(&name).join("Cargo.toml")).lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some(section) = line.strip_prefix('[') {
                let section = section.trim_end_matches(']');
                linked = (section == "dependencies"
                    || section.starts_with("dependencies.")
                    || section.contains(".dependencies"))
                    && !section.contains("dev-dependencies")
                    && !section.contains("build-dependencies");
                continue;
            }
            if let Some((_, dep)) = line.split_once("path = \"../")
                && linked
                && let Some((dep, _)) = dep.split_once('"')
            {
                queue.push(dep.to_owned());
            }
        }
    }
    seen
}

/// The scanner finds creations in production code and ignores comments and test items.
#[test]
fn the_scanner_sees_production_code_only() {
    let src = "fn a() {\n    let c = std::process::Command::new(x);\n}\n// CreateProcessW in a comment\n\
               /* WinExec in a block /* nested */ comment */\n\
               #[cfg(test)]\nmod tests {\n    fn t() { std::process::Command::new(y); }\n}\n\
               #[cfg(test)]\n#[path = \"t.rs\"]\nmod t;\nfn b() { ShellExecuteW(); }\n";
    assert_eq!(
        creations(&production(src), &[]),
        [
            "process::Command::new(x)",
            "Command::new(x)",
            "ShellExecuteW()"
        ]
    );
}

/// N3-SG5R-07: a `#[cfg(test)]` item is left out up to its own end, so the production code after it is scanned:
/// after a one-line braced item, an item closed by `];` or `};`, a multi-line attribute before `mod t;`, a block
/// whose strings, characters and comments hold braces, a function whose generics hold a `,`, and an indented item.
#[test]
fn a_test_item_is_left_out_up_to_its_own_end() {
    let forms = [
        "#[cfg(test)]\nfn t() {}\n",
        "#[cfg(test)]\nimpl A for B {}\n",
        "#[cfg(test)]\nconst T: [&str; 2] = [\n    \"a\",\n    \"b\",\n];\n",
        "#[cfg(test)]\nstatic S: S = S {\n    a: 1,\n};\n",
        "#[cfg(test)]\n#[allow(\n    clippy::unwrap_used,\n    clippy::indexing_slicing\n)]\nmod t;\n",
        "#[cfg(test)]\nmod tests {\n    const A: &str = \"}\";\n    const B: &str = r#\"}\"#;\n    // }\n    \
         fn t() {\n        let c = '{';\n        Command::new(test);\n    }\n}\n",
        "#[cfg(test)]\npub(crate) fn t(a: u8) -> Result<Rows, String> {\n    Command::new(test)\n}\n",
        "impl A {\n    #[cfg(test)]\n    fn t() {}\n}\n",
    ];
    for form in forms {
        let src = format!("{form}fn p() {{\n    let c = Command::new(after);\n}}\n");
        assert_eq!(
            creations(&production(&src), &[]),
            ["Command::new(after)"],
            "{form}"
        );
    }
}

/// A `#[cfg(test)]` match arm or field ends at its `,`: the arms and fields after it are scanned.
#[test]
fn a_test_match_arm_or_field_ends_at_its_comma() {
    let src = "fn m(x: u8) {\n    match x {\n        #[cfg(test)]\n        0 => t(Command::new(test)),\n        \
               _ => run(Command::new(arm)),\n    }\n}\nstruct S {\n    #[cfg(test)]\n    pub probe: bool,\n    \
               a: u8,\n}\n";
    let text = production(src);
    assert_eq!(
        text,
        "fn m(x:u8){match x{_=>run(Command::new(arm)),}}struct S{a:u8,}"
    );
    assert_eq!(creations(&text, &[]).len(), 1, "{text}");
}

/// N3-SG5R-08: a renamed std `Command`, a `Command::new` split over lines, and a `perfy_win::helper` spawn function
/// named in a call or an import are found.
#[test]
fn renamed_split_and_helper_spawns_are_found() {
    let found = |src: &str| creations(&production(src), &[]);
    assert_eq!(
        found("use std::process::{Child, Command as Cmd};\nfn p() { Cmd::new(x); }\n"),
        ["process::{Child,Command as Cmd}"]
    );
    assert_eq!(
        found("use std::process::Command as Cmd;\n"),
        ["process::Command as Cmd"]
    );
    assert_eq!(
        found("fn p() {\n    let c = Command\n        ::new(x);\n}\n"),
        ["Command::new(x)"]
    );
    assert_eq!(
        found(
            "use perfy_win::helper as h;\nuse perfy_win::helper::{self as g};\nuse perfy_win::helper::*;\n"
        ),
        ["helper as h", "helper::{self as g}", "helper::*"]
    );
    let spawns = |src: &str| helper_spawns(&production(src));
    assert_eq!(
        spawns("fn p() { perfy_win::helper::spawn_in(&exe, &args); }\n"),
        ["spawn_in"]
    );
    assert_eq!(
        spawns("use perfy_win::helper::{\n    Job,\n    spawn,\n};\nfn p() { spawn(&exe); }\n"),
        ["spawn"]
    );
    assert_eq!(
        spawns(
            "use perfy_win::helper::spawn_piped;\nfn p() { helper\n    ::spawn_with_output(x); }\n"
        ),
        ["spawn_piped", "spawn_with_output"]
    );
    assert_eq!(
        spawns("fn p() { child::spawn(x); pawnio_helper::spawn(y); }\n"),
        Vec::<String>::new()
    );
}

/// N3-SG5R-09: the scanned crates are the ones the collector links, read from the manifests.
#[test]
fn the_scanned_crates_are_the_ones_the_collector_links() {
    let mut expected: BTreeSet<String> = CRATES.iter().map(|c| (*c).to_owned()).collect();
    expected.insert("perfy-win".to_owned());
    assert_eq!(linked_crates(&crates_root()), expected);
}

#[test]
fn the_collector_creates_no_process_but_the_presentmon_child() {
    let root = crates_root();
    let mut spawns = Vec::new();
    for name in CRATES {
        let mut files = Vec::new();
        sources(&root.join(name).join("src"), &mut files);
        assert!(!files.is_empty(), "{name} has no sources");
        for path in files {
            let text = production(&read(&path));
            assert_eq!(
                creations(&text, &[]),
                Vec::<String>::new(),
                "{}: a process creation in production code",
                path.display()
            );
            spawns.extend(helper_spawns(&text).into_iter().map(|n| (path.clone(), n)));
        }
    }
    let child = root
        .join("perfy-collect")
        .join("src")
        .join("frametiming")
        .join("child.rs");
    assert_eq!(
        spawns,
        [(child, "spawn_with_output".to_owned())],
        "one PresentMon spawn site"
    );
}

/// `perfy-win` creates processes only in `helper.rs`, the spawn functions whose handle lists this rule relies on,
/// with one `CreateProcessW` call (`spawn_inner`); the full list of names applies everywhere else (N3-SG5R-10).
#[test]
fn perfy_win_creates_processes_only_in_its_helper_module() {
    let mut files = Vec::new();
    sources(&crates_root().join("perfy-win").join("src"), &mut files);
    let mut helper_seen = false;
    for path in files {
        let text = production(&read(&path));
        let helper = path.file_name().is_some_and(|n| n == "helper.rs");
        let allowed: &[&str] = if helper { &["CreateProcessW"] } else { &[] };
        assert_eq!(
            creations(&text, allowed),
            Vec::<String>::new(),
            "{}: a process creation outside helper.rs's CreateProcessW",
            path.display()
        );
        assert_eq!(
            helper_spawns(&text),
            Vec::<String>::new(),
            "{}: a helper spawn inside perfy-win",
            path.display()
        );
        if helper {
            helper_seen = true;
            assert_eq!(
                text.matches("CreateProcessW(").count(),
                1,
                "one CreateProcessW call in helper.rs"
            );
        }
    }
    assert!(helper_seen, "helper.rs is scanned");
}
