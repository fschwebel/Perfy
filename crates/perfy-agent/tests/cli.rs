//! Behaviour of the command-line entry point of `perfy-agent`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-agent"))
        .args(args)
        .output()
        .expect("the binary starts")
}

#[test]
fn version_prints_name_and_version() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("perfy-agent {}", perfy_model::build::version_text())
    );
}

/// CP.1: the NVML probe writes its report to a new file and never overwrites one (any machine: with or without an
/// NVIDIA GPU, the report names what it found).
#[test]
fn the_nvml_probe_writes_a_new_report_file_once() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "perfy-test-nvml-{}-{nanos}.json",
        std::process::id()
    ));
    let path_text = path.to_str().unwrap().to_owned();
    let out = run(&["--probe-nvml", &path_text]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = std::fs::read_to_string(&path).unwrap();
    assert!(
        report.starts_with("{\"schema\":\"perfy-nvml-probe/1\""),
        "{report}"
    );
    assert!(report.is_ascii());
    let again = run(&["--probe-nvml", &path_text]);
    assert_eq!(
        again.status.code(),
        Some(1),
        "an existing file is never overwritten"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), report);
    std::fs::remove_file(&path).unwrap();
}

/// A fresh path in the temporary folder for one test's report.
fn report_path(label: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "perfy-test-{label}-{}-{nanos}.json",
        std::process::id()
    ))
}

/// A minimal JSON well-formedness check (objects, arrays, strings, numbers, literals), enough to prove the report
/// parses; returns the index after the value at `i`.
fn json_value(s: &[u8], i: usize) -> Result<usize, String> {
    let ws = |mut i: usize| {
        while s.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let i = ws(i);
    let err = |what: &str, at: usize| Err(format!("{what} at byte {at}"));
    match s.get(i) {
        Some(b'{') | Some(b'[') => {
            let object = s[i] == b'{';
            let close = if object { b'}' } else { b']' };
            let mut j = ws(i + 1);
            if s.get(j) == Some(&close) {
                return Ok(j + 1);
            }
            loop {
                if object {
                    if s.get(j) != Some(&b'"') {
                        return err("key expected", j);
                    }
                    j = ws(json_value(s, j)?);
                    if s.get(j) != Some(&b':') {
                        return err("colon expected", j);
                    }
                    j += 1;
                }
                j = ws(json_value(s, j)?);
                match s.get(j) {
                    Some(b',') => j += 1,
                    Some(c) if *c == close => return Ok(j + 1),
                    _ => return err("comma or close expected", j),
                }
            }
        }
        Some(b'"') => {
            let mut j = i + 1;
            loop {
                match s.get(j) {
                    Some(b'\\') => j += 2,
                    Some(b'"') => return Ok(j + 1),
                    Some(c) if *c < 0x20 => return err("control character in string", j),
                    Some(_) => j += 1,
                    None => return err("unterminated string", j),
                }
            }
        }
        Some(c) if c.is_ascii_digit() || *c == b'-' => {
            let mut j = i + 1;
            while s
                .get(j)
                .is_some_and(|c| c.is_ascii_digit() || b".eE+-".contains(c))
            {
                j += 1;
            }
            Ok(j)
        }
        _ => {
            for word in ["true", "false", "null"] {
                if s.get(i..i + word.len()) == Some(word.as_bytes()) {
                    return Ok(i + word.len());
                }
            }
            err("value expected", i)
        }
    }
}

/// Item 166: the preflight writes a well-formed report with every section on this machine (non-elevated; whatever
/// the folder verdicts are, the command succeeds once the file is written).
#[test]
fn the_preflight_writes_a_valid_report_with_every_section() {
    let path = report_path("preflight");
    let out = run(&["--preflight", path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(report.is_ascii());
    let end = json_value(report.as_bytes(), 0).unwrap_or_else(|e| panic!("{e}: {report}"));
    assert_eq!(report[end..].trim(), "", "{report}");
    let head = format!(
        "{{\"schema\":\"perfy-preflight/1\",\"perfy\":\"{}\",\"ok\":",
        perfy_model::build::version_text()
    );
    assert!(report.starts_with(&head), "{report}");
    // Folder names compared without case: GetSystemDirectoryW may answer `C:\WINDOWS\system32`.
    let lower = report.to_ascii_lowercase();
    for key in [
        "\"windows\":{\"build\":",
        "\"product_type\":",
        "\"token\":{\"elevated\":false,\"account\":\"user\",\"vendor_signer_path\":true",
        "\"folders\":[{\"path\":\"C:\\\\\",\"checks\":[\"service image check\"",
        "{\"path\":\"C:\\\\Program Files\",\"checks\":[\"service image check\",\"vendor library loader\"]",
        "\"data folder check\"",
        "\\\\System32\",\"checks\":[\"vendor library loader\"],\"verdict\":\"pass\"}",
        "\"libraries\":[{\"vendor\":\"NVIDIA\",\"path\":",
        "\\\\amdadlx64.dll\",\"present\":",
        "\"notes\":[",
    ] {
        assert!(
            lower.contains(&key.to_ascii_lowercase()),
            "{key} missing: {report}"
        );
    }
}

/// Item 166: an existing file is never overwritten; the command exits 1 and the file keeps its content.
#[test]
fn the_preflight_refuses_an_existing_file_without_changing_it() {
    let path = report_path("preflight-exists");
    std::fs::write(&path, b"kept").unwrap();
    let out = run(&["--preflight", path.to_str().unwrap()]);
    let kept = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        (out.status.code(), kept.as_slice()),
        (Some(1), b"kept".as_slice())
    );
}

#[test]
fn unknown_command_exits_with_usage_error() {
    let out = run(&["no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
}
