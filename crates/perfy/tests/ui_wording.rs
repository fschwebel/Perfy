//! Wording hygiene of the window's own texts (H2-13, BC-1036): a string the user can read names no planning-document
//! id such as "(DEC-101)", "(BC-276)", "(LUI-10)" or "(M4a)". The scan reads the source of the `ui` module, line by
//! line, skips comments and leaves out each file's `#[cfg(test)]` items, each up to its own end (BC-2402: the scan
//! stopped at a file's first `#[cfg(test)]`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../src/source_scan_tests.rs"]
mod source_scan;

use std::path::{Path, PathBuf};

/// Whether `line` holds "(" followed by 2 to 4 capital letters, "-" and a digit ("(DEC-101)"), or "(M" and a digit
/// ("(M4a)").
fn has_plan_id(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.iter().enumerate().any(|(i, b)| {
        if *b != b'(' {
            return false;
        }
        let rest = &bytes[i + 1..];
        let letters = rest.iter().take_while(|c| c.is_ascii_uppercase()).count();
        let after = rest.get(letters).copied();
        let next = rest.get(letters + 1).copied();
        let ticket = (2..=4).contains(&letters)
            && after == Some(b'-')
            && next.is_some_and(|c| c.is_ascii_digit());
        let milestone = letters == 1
            && rest.first() == Some(&b'M')
            && after.is_some_and(|c| c.is_ascii_digit());
        ticket || milestone
    })
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn the_scan_finds_ids_and_only_ids() {
    assert!(has_plan_id("the agent loads it (DEC-101)\""));
    assert!(has_plan_id("\"the profile's names (BC-276)\""));
    assert!(has_plan_id("\"an agent restart (LUI-10)\""));
    assert!(has_plan_id("\"the sensors (M4a)\""));
    assert!(!has_plan_id("\"Memory (DDR5) at 6000 MT/s\""));
    assert!(!has_plan_id("\"Cost (high), Tctl (CPU)\""));
    assert!(!has_plan_id("\"rank (1 of 3)\""));
}

/// No user-facing string of the window names a planning-document id.
#[test]
fn no_text_of_the_window_names_a_planning_id() {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui"),
        &mut files,
    );
    assert!(files.len() > 20, "the scan found the sources");
    let mut hits = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read source");
        let production = source_scan::without_test_items(&text);
        for (n, line) in production.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let code = line.split(" // ").next().unwrap_or(line);
            if has_plan_id(code) {
                hits.push(format!("{}:{}: {}", file.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "plan ids in user-facing text:\n{}",
        hits.join("\n")
    );
}

/// Whether `line` formats a CCD name by hand: "CCD {" followed by anything, as in `format!("CCD {ccd}")` or
/// `"CPU CCD {} core {}"`.
fn formats_a_ccd_name(line: &str) -> bool {
    line.contains("CCD {")
}

#[test]
fn the_ccd_scan_finds_hand_formatted_names_only() {
    assert!(formats_a_ccd_name("format!(\"CCD {ccd} {v}\")"));
    assert!(formats_a_ccd_name("\"{} (CCD {} core {}, SMT {})\""));
    assert!(formats_a_ccd_name("format!(\"CPU CCD {}\", n)"));
    assert!(!formats_a_ccd_name("ui.label(\"CCD\")"));
    assert!(!formats_a_ccd_name("ccd_label(ccd, vcache)"));
    assert!(!formats_a_ccd_name("\"CCD parked\""));
}

/// VCACHE-EVERYWHERE: the window names a CCD only through `cpu_view::ccd_label` (or `Topology::label`, which calls
/// it), so that "(V-Cache)" follows the CCD on every page. A user-facing string that formats "CCD {" anywhere else
/// would forget the mark; the scan reads the source of the crate, skips comments and leaves out each file's
/// `#[cfg(test)]` items (BC-2402).
#[test]
fn every_ccd_name_goes_through_the_one_label_function() {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 20, "the scan found the sources");
    let mut hits = Vec::new();
    let mut label_function_lines = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read source");
        let is_cpu_view = file.file_name().is_some_and(|n| n == "cpu_view.rs");
        let mut in_label_function = false;
        let production = source_scan::without_test_items(&text);
        for (n, line) in production.lines().enumerate() {
            if is_cpu_view && line.starts_with("pub fn ccd_label(") {
                in_label_function = true;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            let code = line.split(" // ").next().unwrap_or(line);
            if formats_a_ccd_name(code) {
                if in_label_function {
                    label_function_lines += 1;
                } else {
                    hits.push(format!("{}:{}: {}", file.display(), n + 1, line.trim()));
                }
            }
            if in_label_function && line == "}" {
                in_label_function = false;
            }
        }
    }
    assert!(
        label_function_lines >= 2,
        "the scan found ccd_label's own formats"
    );
    assert!(
        hits.is_empty(),
        "a CCD named without cpu_view::ccd_label (use it, or Topology::label):\n{}",
        hits.join("\n")
    );
}
