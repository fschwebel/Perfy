//! Executables built by cargo, taken from its JSON messages (`--message-format=json`), so that the
//! checks inspect exactly the files cargo produced, whatever the target directory (`CARGO_TARGET_DIR`,
//! a worktree, a fresh release folder).

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Runs `cargo <args> --message-format=json` and returns every executable it produced or found fresh.
pub fn build_executables(args: &[&str]) -> Result<Vec<PathBuf>, String> {
    let out = Command::new(env!("CARGO"))
        .args(args)
        .arg("--message-format=json")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo {} failed", args.join(" ")));
    }
    Ok(executables(&String::from_utf8_lossy(&out.stdout)))
}

/// The executables named in cargo's JSON messages (one message per line).
pub fn executables(messages: &str) -> Vec<PathBuf> {
    messages
        .lines()
        .filter(|line| line.contains("\"reason\":\"compiler-artifact\""))
        .filter_map(|line| json_string(line, "executable"))
        .map(PathBuf::from)
        .collect()
}

/// The decoded string value of the first `"key":"..."` in `line`; `None` when absent or `null`.
fn json_string(line: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\":\"");
    let start = line.find(&pattern)? + pattern.len();
    let mut out = String::new();
    let mut chars = line[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// File stem of an executable (`perfy-collector` for `...\perfy-collector.exe`).
pub fn stem(path: &std::path::Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_are_read_from_artifact_messages_only() {
        let messages = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"perfy-model"},"executable":null,"fresh":true}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"perfy"},"executable":"D:\\wt\\target\\x86_64-pc-windows-msvc\\release\\perfy.exe","fresh":false}"#,
            "\n",
            r#"{"reason":"build-script-executed","executable":"D:\\not\\an\\artifact.exe"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        let found = executables(messages);
        assert_eq!(
            found,
            [PathBuf::from(
                r"D:\wt\target\x86_64-pc-windows-msvc\release\perfy.exe"
            )]
        );
        assert_eq!(stem(&found[0]), "perfy");
    }

    #[test]
    fn json_escapes_are_decoded() {
        assert_eq!(
            json_string(r#"{"k":"a\"b\\c\u0041\/d"}"#, "k").as_deref(),
            Some("a\"b\\cA/d")
        );
        assert_eq!(json_string(r#"{"k":"unterminated"#, "k"), None);
        assert_eq!(json_string(r#"{"k":null}"#, "k"), None);
    }
}
