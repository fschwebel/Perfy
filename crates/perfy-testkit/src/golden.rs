//! Golden-file assertions. With `PERFY_BLESS=1` the expected file is (re)written instead of compared.

use std::path::Path;

fn bless() -> bool {
    std::env::var("PERFY_BLESS").is_ok_and(|v| v == "1")
}

/// Compares `actual` with the text file at `expected` (line endings normalized to LF).
pub fn assert_text(expected: &Path, actual: &str) {
    let actual = actual.replace("\r\n", "\n");
    if bless() {
        if let Some(dir) = expected.parent() {
            std::fs::create_dir_all(dir).expect("create golden directory");
        }
        std::fs::write(expected, &actual).expect("write golden file");
        return;
    }
    let wanted = std::fs::read_to_string(expected)
        .unwrap_or_else(|e| {
            panic!(
                "missing golden file {} ({e}); run with PERFY_BLESS=1",
                expected.display()
            )
        })
        .replace("\r\n", "\n");
    if wanted != actual {
        panic!(
            "golden mismatch for {}\n--- expected\n{wanted}\n--- actual\n{actual}\n(run with PERFY_BLESS=1 to accept)",
            expected.display()
        );
    }
}

/// Renders bytes as a hex dump (16 bytes per line) for golden comparison of binary formats.
pub fn hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        out.push_str(&format!("{:08x} ", i * 16));
        for b in chunk {
            out.push_str(&format!(" {b:02x}"));
        }
        out.push('\n');
    }
    out
}

/// The bytes of a hex dump written by [`hex_dump`] (the offset column is skipped). Panics on a malformed dump:
/// goldens are test inputs.
pub fn from_hex_dump(text: &str) -> Vec<u8> {
    text.lines()
        .flat_map(|line| line.split_whitespace().skip(1))
        .map(|b| u8::from_str_radix(b, 16).expect("hex byte"))
        .collect()
}

/// Compares bytes with a golden hex dump.
pub fn assert_bytes(expected: &Path, actual: &[u8]) {
    assert_text(expected, &hex_dump(actual));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestDir;

    #[test]
    fn hex_dump_is_stable() {
        assert_eq!(
            hex_dump(&[0, 1, 255]),
            "00000000  00 01 ff\n",
            "one short line"
        );
        assert_eq!(hex_dump(&[7; 17]).lines().count(), 2);
        let bytes: Vec<u8> = (0..=40).collect();
        assert_eq!(from_hex_dump(&hex_dump(&bytes)), bytes, "round trip");
    }

    #[test]
    fn matching_text_passes_and_mismatch_panics() {
        let dir = TestDir::new("golden");
        let path = dir.join("g.txt");
        std::fs::write(&path, "a\r\nb\n").expect("write");
        assert_text(&path, "a\nb\n");
        let caught = std::panic::catch_unwind(|| assert_text(&path, "other"));
        assert!(caught.is_err());
    }
}
