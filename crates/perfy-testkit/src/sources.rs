//! Scans of a crate's own test sources for rules that no compiler checks. Test code is a file whose name holds
//! `test`, a file under a `tests` folder, or an inline `#[cfg(test)]` module of another file (from its `mod name {`
//! line to the `}` that closes it at the same indent, as rustfmt writes it). Comment lines are left out.
//!
//! [`flushing_store_writers`]: the store writers of tests that commit with a flush (BC-3334).

use std::path::Path;

/// A Rust source file: its path relative to the scanned root, with `/`, and its text.
#[derive(Debug, Clone)]
pub struct Source {
    pub path: String,
    pub text: String,
}

/// The `.rs` files under the folders `dirs` of `root` (each relative to `root`; a missing folder is skipped),
/// sorted by path. Panics on a folder or a file it cannot read.
pub fn rust_files(root: &Path, dirs: &[&str]) -> Vec<Source> {
    let mut out = Vec::new();
    for dir in dirs {
        let dir = root.join(dir);
        if dir.is_dir() {
            collect(root, &dir, &mut out);
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<Source>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for entry in entries {
        let path = entry
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let rel = path.strip_prefix(root).unwrap_or(&path);
            out.push(Source {
                path: rel.to_string_lossy().replace('\\', "/"),
                text,
            });
        }
    }
}

/// The line numbers (from 1) of the test code of `source`, comment lines left out.
pub fn test_lines(source: &Source) -> Vec<usize> {
    let lines: Vec<&str> = source.text.lines().collect();
    let name = source.path.rsplit('/').next().unwrap_or_default();
    let whole = name.contains("test")
        || source.path.starts_with("tests/")
        || source.path.contains("/tests/");
    let mut test = vec![whole; lines.len()];
    if !whole {
        for (i, line) in lines.iter().enumerate() {
            if line.trim() != "#[cfg(test)]" {
                continue;
            }
            let indent = &line[..line.len() - line.trim_start().len()];
            let mut j = i + 1;
            while lines
                .get(j)
                .is_some_and(|l| l.trim_start().starts_with("#["))
            {
                j += 1;
            }
            let Some(head) = lines.get(j) else { continue };
            if !is_inline_mod(head, indent) {
                continue;
            }
            let close = format!("{indent}}}");
            let end = (j + 1..lines.len())
                .find(|&k| lines[k] == close)
                .unwrap_or(lines.len() - 1);
            for t in &mut test[j..=end] {
                *t = true;
            }
        }
    }
    (0..lines.len())
        .filter(|&i| test[i] && !lines[i].trim_start().starts_with("//"))
        .map(|i| i + 1)
        .collect()
}

/// `line` opens an inline module at `indent`: `mod name {`, with `pub` or `pub(...)` before it.
fn is_inline_mod(line: &str, indent: &str) -> bool {
    let Some(rest) = line.strip_prefix(indent) else {
        return false;
    };
    let rest = rest
        .strip_prefix("pub(crate) ")
        .or_else(|| rest.strip_prefix("pub(super) "))
        .or_else(|| rest.strip_prefix("pub "))
        .unwrap_or(rest);
    rest.strip_prefix("mod ")
        .and_then(|r| r.strip_suffix(" {"))
        .is_some_and(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
}

/// A writer counts as one without a flush when `no_flush` (also `no_flush_conn`) follows its call within this many
/// lines, the call's own line included, and before the next function or test ([`starts_item`]), so that the call
/// of a neighbouring test does not count.
pub const NO_FLUSH_WITHIN: usize = 12;

/// `line` starts a function or a test: it begins with `fn `, `pub fn `, `pub(...) fn ` or `#[test]`.
fn starts_item(line: &str) -> bool {
    let t = line.trim_start();
    let t = t
        .strip_prefix("pub(crate) ")
        .or_else(|| t.strip_prefix("pub(super) "))
        .or_else(|| t.strip_prefix("pub "))
        .unwrap_or(t);
    t.starts_with("fn ") || t.starts_with("#[test]")
}

/// The text that marks a writer that keeps `FULL` on purpose, on its call's line or on one of the
/// [`MARK_ABOVE`] lines above it, with the reason: `// keeps FULL: a crash test's child writer`.
pub const KEEPS_FULL: &str = "keeps FULL";

/// How many lines above a writer's call its [`KEEPS_FULL`] mark may stand.
pub const MARK_ABOVE: usize = 3;

/// BC-3334: the store writers made in the test code of `sources` that commit with a flush (`synchronous=FULL`):
/// each call of one of `calls` (for example `"Writer::new"`, called with an argument: `Writer::new()` is another
/// type's) that `no_flush` does not follow within [`NO_FLUSH_WITHIN`] lines and that no [`KEEPS_FULL`] mark
/// explains, outside the files of `kept` (paths relative to the root, whose writers all keep `FULL`). Returns
/// `path:line: text` for each.
pub fn flushing_store_writers(sources: &[Source], calls: &[&str], kept: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for source in sources.iter().filter(|s| !kept.contains(&s.path.as_str())) {
        let lines: Vec<&str> = source.text.lines().collect();
        for n in test_lines(source) {
            let i = n - 1;
            let line = lines[i];
            if !calls.iter().any(|call| calls_writer(line, call)) {
                continue;
            }
            let followed = lines[i..lines.len().min(i + NO_FLUSH_WITHIN)]
                .iter()
                .enumerate()
                .take_while(|(k, l)| *k == 0 || !starts_item(l))
                .any(|(_, l)| l.contains("no_flush"));
            let marked = lines[i.saturating_sub(MARK_ABOVE)..=i]
                .iter()
                .any(|l| l.contains(KEEPS_FULL));
            if !followed && !marked {
                out.push(format!("{}:{n}: {}", source.path, line.trim()));
            }
        }
    }
    out
}

/// `line` calls `call` with an argument (or with its arguments on the next lines): `call(` not preceded by a
/// character of an identifier, not followed by `)`, and not its definition (`fn call(`).
fn calls_writer(line: &str, call: &str) -> bool {
    let pattern = format!("{call}(");
    line.match_indices(&pattern).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + pattern.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
            && after != Some(')')
            && !line[..at].trim_end().ends_with("fn")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str, text: &str) -> Source {
        Source {
            path: path.to_owned(),
            text: text.to_owned(),
        }
    }

    const CALLS: [&str; 3] = ["fixture", "Writer::new", "Writer::resume"];

    /// A crafted file for each case the scan tells apart; only the first two writers of `a_tests.rs`, the one in
    /// the inline test module of `lib.rs` and the one under `tests/` commit with a flush.
    fn crafted() -> Vec<Source> {
        vec![
            source(
                "src/a_tests.rs",
                "fn one() {\n    let w = Writer::new(conn, policy);\n}\n\
                 fn two() {\n    let (w, s) = fixture(dir, policy);\n}\n\
                 fn three() {\n    let w = Writer::resume(conn, policy).expect(\"w\");\n    no_flush(&w);\n}\n\
                 fn four() {\n    // keeps FULL: a crash test's child writer\n    let w = Writer::resume(\n        \
                 conn,\n    );\n}\n\
                 fn five() {\n    let mut w = bytes::Writer::new();\n    let (w, s) = sealed_fixture(dir);\n}\n\
                 fn fixture(dir: &Path) {}\n\
                 // A comment that names Writer::new(conn, policy).\n",
            ),
            source(
                "src/lib.rs",
                "pub fn run() {\n    let w = Writer::new(conn, policy);\n}\n\
                 mod inner {\n    #[cfg(test)]\n    pub(crate) mod count {\n        fn f() {}\n    }\n    \
                 fn prod() {\n        let w = Writer::new(conn, policy);\n    }\n}\n\
                 #[cfg(test)]\n#[path = \"x_tests.rs\"]\nmod x_tests;\n\
                 fn prod_after() {\n    let w = Writer::new(conn, policy);\n}\n\
                 #[cfg(test)]\nmod tests {\n    fn t() {\n        let w = Writer::new(conn, policy);\n    }\n}\n\
                 fn prod_last() {\n    let w = Writer::new(conn, policy);\n}\n",
            ),
            source(
                "tests/query.rs",
                "fn t() {\n    let w = perfy_store::Writer::new(conn, policy);\n}\n",
            ),
            source(
                "src/bench_tests.rs",
                "fn b() {\n    let w = Writer::new(conn, policy);\n}\n",
            ),
        ]
    }

    #[test]
    fn the_scan_finds_the_test_writers_without_no_flush_or_a_mark() {
        assert_eq!(
            flushing_store_writers(&crafted(), &CALLS, &["src/bench_tests.rs"]),
            [
                "src/a_tests.rs:2: let w = Writer::new(conn, policy);",
                "src/a_tests.rs:5: let (w, s) = fixture(dir, policy);",
                "src/lib.rs:22: let w = Writer::new(conn, policy);",
                "tests/query.rs:2: let w = perfy_store::Writer::new(conn, policy);",
            ]
        );
    }

    #[test]
    fn a_kept_file_is_left_out_only_when_listed() {
        let found = flushing_store_writers(&crafted(), &CALLS, &[]);
        assert!(
            found.contains(&"src/bench_tests.rs:2: let w = Writer::new(conn, policy);".to_owned()),
            "{found:?}"
        );
    }
}
