//! The process-creation scanner of BC-2610, one copy for the scans of the four shipped binaries (N4-PRIV-01,
//! N4-PRIV-02): the collector's `tests/process_creation.rs`, which also holds the scanner's own tests,
//! `perfy-broker`'s `broker::tests`, `perfy-agent`'s `supervisor::tests` and `perfy`'s `ui::local::tests` include
//! this file through `#[path]`, in test code only. The collector's `doctor::tests` use its reader for the one-copy
//! scan of the privileged-account rule (BC-2401, N4-PRIV-05).
//!
//! It reads the production text of a source file: comments, `_tests.rs` files and `#[cfg(test)]` items are left
//! out, each item up to its own end (BC-2402, N3-SG5R-07), and whitespace is collapsed, so a call split over lines
//! is seen whole (N3-SG5R-08). String literals stay in the text: a name in a string is a false positive, which
//! fails loudly. Imports are read too: std's `Command` imported in a list and a renamed or glob-imported
//! `perfy_win::helper` are creations, since the names after them are no longer the ones searched for.

// Each scan uses a part of this file.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Process creation, found anywhere in the production text: std's `Command`, and the Win32, native and shell
/// calls (`CreateProcess*`, `NtCreateProcess*`, `NtCreateUserProcess`, `RtlCreateUserProcess`, `ShellExecute*`,
/// `WinExec`).
pub const FORBIDDEN: [&str; 6] = [
    "process::Command",
    "Command::new(",
    "CreateProcess",
    "CreateUserProcess",
    "ShellExecute",
    "WinExec",
];

/// The C runtime's process functions (`system`, `popen`, the `spawn` and `exec` families), found at the start of
/// a name.
pub const FORBIDDEN_CRT: [&str; 7] = [
    "_wsystem", "_popen", "_wpopen", "_spawn", "_wspawn", "_exec", "_wexec",
];

/// `perfy_win::helper`'s process-creating functions (the window's `start_program` too, BC-2610; its
/// `start_elevated`, Windows' elevation service starting Perfy's setup, 211c; its `open_url`, the default
/// browser opening the issue form, item 439).
pub const SPAWNS: [&str; 7] = [
    "spawn",
    "spawn_in",
    "spawn_piped",
    "spawn_with_output",
    "start_program",
    "start_elevated",
    "open_url",
];

/// The rule that a [`creation_kinds`] entry names when std's `Command` is imported in a list.
pub const LIST_IMPORT: &str = "process::{";

/// The rules that a [`creation_kinds`] entry names when `perfy_win::helper` is renamed or glob-imported.
pub const HELPER_RENAMED: &str = "helper as";
pub const HELPER_GLOB: &str = "helper::*";
pub const HELPER_LIST_RENAMED: &str = "helper::{";

/// The names that make a handle inheritable or copy one into another process, found anywhere in the production
/// text: the inherit flag of `SECURITY_ATTRIBUTES` (and `CreateProcessW`'s `bInheritHandles`), `SetHandleInformation`
/// and `HANDLE_FLAG_INHERIT`, `DuplicateHandle`, `OBJ_INHERIT`, and `perfy_win::helper`'s own `inheritable_pipe`. A
/// process that creates a child through `std::process::Command` names none of them (N4-PRIV-02).
pub const INHERITANCE: [&str; 6] = [
    "bInheritHandle",
    "SetHandleInformation",
    "HANDLE_FLAG_INHERIT",
    "DuplicateHandle",
    "OBJ_INHERIT",
    "inheritable_pipe",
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
pub fn production(src: &str) -> String {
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

/// The process creations in a flattened production text, each as its rule and its context: a [`FORBIDDEN`] name
/// (the whole names in `allowed` excepted), a [`FORBIDDEN_CRT`] name, std's `Command` imported in a list (renamed
/// or not: `use std::process::{Child, Command}`, `{Command as Cmd}`; [`LIST_IMPORT`]), and `perfy_win::helper`
/// renamed or glob-imported ([`HELPER_RENAMED`], [`HELPER_GLOB`], [`HELPER_LIST_RENAMED`]), which would hide its
/// spawn functions from [`helper_spawns`].
fn find_creations(flat: &str, allowed: &[&str]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for pattern in FORBIDDEN {
        for (at, _) in flat.match_indices(pattern) {
            let begin = word_begin(flat, at);
            let mut end = at + pattern.len();
            if pattern.ends_with(is_ident) {
                end = word_end(flat, end);
            }
            if !allowed.contains(&&flat[begin..end]) {
                out.push((pattern, context(flat, begin)));
            }
        }
    }
    for pattern in FORBIDDEN_CRT {
        for (at, _) in flat.match_indices(pattern) {
            if word_begin(flat, at) == at {
                out.push((pattern, context(flat, at)));
            }
        }
    }
    for (at, _) in flat.match_indices(LIST_IMPORT) {
        let items = list_items(group_inner(&flat[at + LIST_IMPORT.len()..]));
        if items
            .iter()
            .any(|i| *i == "Command" || i.starts_with("Command as "))
        {
            out.push((LIST_IMPORT, context(flat, at)));
        }
    }
    for (at, _) in flat.match_indices("helper") {
        if word_begin(flat, at) != at {
            continue;
        }
        let rest = &flat[at + "helper".len()..];
        let rule = if rest.starts_with(" as ") {
            Some(HELPER_RENAMED)
        } else if rest.starts_with("::*") {
            Some(HELPER_GLOB)
        } else if rest.strip_prefix("::{").is_some_and(|list| {
            list_items(group_inner(list))
                .iter()
                .any(|i| *i == "*" || i.starts_with("self as "))
        }) {
            Some(HELPER_LIST_RENAMED)
        } else {
            None
        };
        if let Some(rule) = rule {
            out.push((rule, context(flat, at)));
        }
    }
    out
}

/// The process creations of [`find_creations`], each shown with its context.
pub fn creations(flat: &str, allowed: &[&str]) -> Vec<String> {
    find_creations(flat, allowed)
        .into_iter()
        .map(|(_, context)| context)
        .collect()
}

/// The rules of the process creations of [`find_creations`]: the name or form each one matched.
pub fn creation_kinds(flat: &str, allowed: &[&str]) -> Vec<&'static str> {
    find_creations(flat, allowed)
        .into_iter()
        .map(|(rule, _)| rule)
        .collect()
}

/// The `perfy_win::helper` spawn functions ([`SPAWNS`]) that a flattened production text names through the
/// module, in a path or an import list (`helper::spawn_in(`, `use perfy_win::helper::{spawn, Job}`,
/// `use perfy_win::helper::start_program as start`).
pub fn helper_spawns(flat: &str) -> Vec<String> {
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

/// Every path through `perfy_win::helper` (a `helper::` that starts a name: `helper::Job`, `use
/// perfy_win::helper::{..}`), each shown with its context: for a binary that names no item of that module.
pub fn helper_paths(flat: &str) -> Vec<String> {
    flat.match_indices("helper::")
        .filter(|(at, _)| word_begin(flat, *at) == *at)
        .map(|(at, _)| context(flat, at))
        .collect()
}

/// The [`INHERITANCE`] names in a flattened production text, one entry per occurrence.
pub fn inheritance(flat: &str) -> Vec<&'static str> {
    INHERITANCE
        .iter()
        .flat_map(|name| flat.match_indices(name).map(|_| *name))
        .collect()
}

/// The `.rs` files under `dir`, test files left out.
pub fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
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

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The `crates` folder (the including crate's parent).
pub fn crates_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates folder")
        .to_path_buf()
}

/// `path` below `root`, with `/` between the parts: what a finding names.
pub fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The first-party crates that `start` links, `start` included: its `path` dependencies and theirs, from the
/// dependency sections of the crates' `Cargo.toml` files (dev- and build-dependencies left out; N3-SG5R-09).
pub fn linked_crates(root: &Path, start: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = vec![start.to_owned()];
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

/// Every process creation, `perfy_win::helper` spawn function and [`INHERITANCE`] name in the production code of
/// the first-party crates that `start` links, `start` and `perfy-win` left out, as `<crate>/<file>: <finding>`:
/// none of them may create a process or make a handle inheritable (`start` has its own rule; `perfy-win` defines
/// both, and the collector's `perfy_win_creates_processes_only_in_its_helper_module` checks its creations).
pub fn linked_crate_findings(start: &str) -> Vec<String> {
    let root = crates_root();
    let mut out = Vec::new();
    for name in linked_crates(&root, start) {
        if name == start || name == "perfy-win" {
            continue;
        }
        let dir = root.join(&name);
        let mut files = Vec::new();
        sources(&dir.join("src"), &mut files);
        assert!(!files.is_empty(), "{name} has no sources");
        for path in files {
            let text = production(&read(&path));
            let shown = format!("{name}/{}", rel(&dir, &path));
            out.extend(
                creations(&text, &[])
                    .into_iter()
                    .chain(helper_spawns(&text))
                    .chain(inheritance(&text).into_iter().map(str::to_owned))
                    .map(|c| format!("{shown}: {c}")),
            );
        }
    }
    out
}

/// The source files of a target's module tree, from its root file (`main.rs`, `lib.rs`), in name order: the
/// root, then each `mod name;` of the production text (test items left out), at the path of its `#[path]`
/// attribute (from the folder of the file that declares it), else at `name.rs` or `name/mod.rs` in the folder of
/// the declaring file's children (its own folder for a `main.rs`, `lib.rs` or `mod.rs`, `<folder>/<stem>` for
/// any other file); the declarations inside an inline `mod name { .. }` take `<children>/name` for both. A
/// declared file that does not exist fails.
pub fn module_files(root_file: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut queue = vec![root_file.to_path_buf()];
    while let Some(file) = queue.pop() {
        if out.contains(&file) {
            continue;
        }
        let dir = file.parent().expect("a folder").to_path_buf();
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let children = if matches!(stem.as_str(), "main" | "lib" | "mod") {
            dir.clone()
        } else {
            dir.join(&stem)
        };
        let flat: Vec<char> = production(&read(&file)).chars().collect();
        declared_modules(&flat, &dir, &children, &mut queue);
        out.push(file);
    }
    out.sort();
    out
}

/// The files of the `mod name;` declarations in `s` (flattened production text), appended to `out`: a `#[path]`
/// is taken from `attr_dir`, a plain declaration from `children`; an inline module's declarations from
/// `children/name` (or its own `#[path]` folder). Literals are skipped, so a `mod` in a string is none.
fn declared_modules(s: &[char], attr_dir: &Path, children: &Path, out: &mut Vec<PathBuf>) {
    let mut path_attr: Option<String> = None;
    let mut i = 0;
    while i < s.len() {
        if at(s, i, "#[path=\"") {
            let from = i + "#[path=\"".len();
            let end = string_end(s, from);
            path_attr = Some(s[from..end.saturating_sub(1).max(from)].iter().collect());
            i = end;
            continue;
        }
        if let Some(end) = literal_end(s, i) {
            i = end;
            continue;
        }
        let starts_word = i == 0 || !is_ident(s[i - 1]);
        if starts_word && at(s, i, "mod ") {
            let from = i + "mod ".len();
            let to = (from..s.len())
                .find(|&k| !is_ident(s[k]))
                .unwrap_or(s.len());
            let name: String = s[from..to].iter().collect();
            match s.get(to) {
                Some(';') => {
                    let file = match path_attr.take() {
                        Some(p) => attr_dir.join(p),
                        None => {
                            let flat = children.join(format!("{name}.rs"));
                            if flat.is_file() {
                                flat
                            } else {
                                children.join(&name).join("mod.rs")
                            }
                        }
                    };
                    assert!(file.is_file(), "module {name}: no file {}", file.display());
                    out.push(file);
                    i = to + 1;
                }
                Some('{') => {
                    let end = group_end(s, to);
                    let inner = &s[to + 1..end.saturating_sub(1).max(to + 1)];
                    let sub = match path_attr.take() {
                        Some(p) => attr_dir.join(p),
                        None => children.join(&name),
                    };
                    declared_modules(inner, &sub, &sub, out);
                    i = end;
                }
                _ => {
                    path_attr = None;
                    i = to;
                }
            }
            continue;
        }
        i += 1;
    }
}
