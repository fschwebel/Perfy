//! Control characters in tracked text files (BC-38, SG1S-F08): a C0 control character other than tab, line
//! feed and carriage return is refused. Such a character comes from text written through an escaping layer
//! (a `\b` in a Python or Rust string literal becomes U+0008, a backtick sequence in PowerShell becomes an
//! escape) and changes what the text says without being visible. In Markdown a tab is refused too: a `\t` of
//! a Windows path written through such a layer becomes a tab (C1-F09: `Perfy\tools` became `Perfy<tab>ools`),
//! and no document of this repository needs one. Run by the licence step, on the files of the git index.

/// Extensions of the text files that are scanned (lower case). Other files (fixtures in binary formats)
/// are not.
const TEXT_EXTENSIONS: &[&str] = &[
    "rs",
    "md",
    "toml",
    "txt",
    "ps1",
    "psm1",
    "psd1",
    "manifest",
    "lock",
    "cpp",
    "c",
    "h",
    "sql",
    "hex",
    "json",
    "yml",
    "yaml",
    "cmd",
    "bat",
    "csv",
    "xml",
    "wxs",
    "sh",
    "py",
    "cfg",
    "ini",
    "gitignore",
    "gitattributes",
];

/// Whether `rel` (forward slashes) is a text file this check scans, by its extension.
fn is_text(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| TEXT_EXTENSIONS.contains(&ext))
}

/// Whether `b` is a C0 control character other than tab, line feed and carriage return.
fn is_refused(b: u8) -> bool {
    b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')
}

/// One problem per line of a text file that holds a refused control character (first one of the line); in
/// Markdown files a tab is refused as well.
pub fn path_problems(rel: &str, content: &[u8]) -> Vec<String> {
    if !is_text(rel) {
        return Vec::new();
    }
    let markdown = rel.to_ascii_lowercase().ends_with(".md");
    let rust = rel.to_ascii_lowercase().ends_with(".rs");
    let mut out = Vec::new();
    for (index, line) in content.split(|&b| b == b'\n').enumerate() {
        let refused = |b: u8| is_refused(b) || (markdown && b == b'\t');
        if let Some((column, &b)) = line.iter().enumerate().find(|&(_, &b)| refused(b)) {
            out.push(format!(
                "{rel}:{}:{}: control character U+{b:04X} in a text file (BC-38)",
                index.saturating_add(1),
                column.saturating_add(1)
            ));
        }
        if rust && let Some(column) = lost_continuation(line) {
            out.push(format!(
                "{rel}:{}:{}: a run of spaces in a long string line, a lost `\\` line continuation (BC-1000)",
                index.saturating_add(1),
                column.saturating_add(1)
            ));
        }
    }
    out
}

/// Longest line a Rust source line with a string continuation reaches when it was written as two lines.
const LONG_LINE: usize = 120;

/// BC-1000: the column of a run of 8 or more spaces after a `"`, between two other characters, on a Rust line
/// longer than [`LONG_LINE`]: the trace of a string continuation (`\` and a line break) that an editing layer
/// removed, which joins the two lines and puts the next line's indentation inside the string.
fn lost_continuation(line: &[u8]) -> Option<usize> {
    if line.len() <= LONG_LINE {
        return None;
    }
    let quote = line.iter().position(|&b| b == b'"')?;
    let mut run = 0usize;
    for (i, &b) in line.iter().enumerate().skip(quote) {
        if b == b' ' {
            run += 1;
            continue;
        }
        if run >= 8 && i > run && line.get(i - run - 1).is_some_and(|&p| p != b'"') {
            return Some(i - run);
        }
        run = 0;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::path_problems;

    #[test]
    fn a_backspace_in_a_text_file_is_refused_with_its_position() {
        // SG1S-F08: "`\bin`" written through a Python string became U+0008 followed by "in".
        let text = b"# Title\n\nthe SDK's `\x08in` folder\n";
        assert_eq!(
            path_problems("docs/dev/PROGRESS.md", text),
            ["docs/dev/PROGRESS.md:3:12: control character U+0008 in a text file (BC-38)"]
        );
    }

    #[test]
    fn every_c0_character_but_tab_lf_and_cr_is_refused() {
        for b in 0u8..0x20 {
            let content = [b'a', b, b'b'];
            let found = path_problems("scripts/x.ps1", &content);
            if matches!(b, b'\t' | b'\n' | b'\r') {
                assert!(found.is_empty(), "{b:#04x}: {found:?}");
            } else {
                assert_eq!(found.len(), 1, "{b:#04x}");
            }
        }
        assert!(path_problems("crates/x/src/lib.rs", b"fn a() {}\r\n\tb();\r\n").is_empty());
        assert_eq!(
            path_problems("Cargo.TOML", b"a\x1b[0m\nb\x07\x07\n").len(),
            2,
            "one problem per line, extension in any case"
        );
    }

    /// Regression (C1-F09, BC-38): a `\t` of a path that became a tab in a Markdown document is refused; a tab
    /// in code stays allowed.
    #[test]
    fn a_tab_in_markdown_is_refused() {
        assert_eq!(
            path_problems(
                "docs/security/tools.md",
                b"x\n  `%LOCALAPPDATA%\\Perfy\tools\\`\n"
            ),
            ["docs/security/tools.md:2:24: control character U+0009 in a text file (BC-38)"]
        );
        assert_eq!(path_problems("README.MD", b"a\\\tb").len(), 1);
        assert!(path_problems("crates/x/src/lib.rs", b"\tlet a = 1;\n").is_empty());
    }

    /// Regression (BC-1000): a string continuation whose backslash and line break were lost leaves a run of spaces in
    /// a long line of a Rust file; short lines, alignment in short strings and other files are not flagged.
    #[test]
    fn a_lost_string_continuation_in_rust_is_refused() {
        let head = "        \"The CPU hit its thermal limit and lost clock speed in {} of CPU-bound seconds, on {days}";
        let joined = format!("{head}{}days with at least 10 min.\",\n", " ".repeat(22));
        assert_eq!(
            path_problems("crates/x/src/lib.rs", joined.as_bytes()),
            [format!(
                "crates/x/src/lib.rs:1:{}: a run of spaces in a long string line, a lost `\\` line continuation \
                 (BC-1000)",
                head.len() + 1
            )]
        );
        assert!(path_problems("crates/x/src/lib.rs", b"    \"name        value\"\n").is_empty());
        assert!(path_problems("docs/x.md", joined.as_bytes()).is_empty());
    }

    #[test]
    fn files_in_other_formats_are_not_scanned() {
        assert!(path_problems("tests/fixtures/smbios.bin", b"\x00\x01\x08").is_empty());
        assert!(path_problems("LICENSE", b"\x0c").is_empty());
    }
}
