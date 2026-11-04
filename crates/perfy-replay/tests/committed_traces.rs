//! Checks the committed replay traces in `tests/fixtures/traces/` against the rules of its README
//! (docs/dev/testing.md §5): only `.ptrace` files and the README, at most 1 MB each, decodable, recorded,
//! and one README row per file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_replay::trace::{Origin, Trace};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const MAX_TRACE_BYTES: u64 = 1_000_000;

fn traces_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/traces")
}

/// File names in the README's trace table: the first cell of each row, in backquotes.
fn listed(readme: &str) -> BTreeSet<String> {
    readme
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|rest| rest.split_once('`').map(|(name, _)| name.to_owned()))
        .collect()
}

#[test]
fn committed_traces_follow_the_rules() {
    let dir = traces_dir();
    let readme = std::fs::read_to_string(dir.join("README.md")).expect("the traces README exists");
    assert!(
        readme.contains("| File | Scenario or fixture | Recorded (UTC date) | Machine profile |"),
        "the README keeps its trace table"
    );
    let rows = listed(&readme);
    let mut files = BTreeSet::new();
    for entry in std::fs::read_dir(&dir).expect("read the traces folder") {
        let entry = entry.expect("folder entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "README.md" {
            continue;
        }
        assert!(
            name.ends_with(".ptrace"),
            "{name}: only .ptrace traces belong here"
        );
        let len = entry.metadata().expect("metadata").len();
        assert!(len <= MAX_TRACE_BYTES, "{name}: {len} bytes, above 1 MB");
        let bytes = std::fs::read(entry.path()).expect("read trace");
        let trace = Trace::from_bytes(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            trace.header.origin,
            Origin::Recorded,
            "{name}: synthetic traces live in code"
        );
        files.insert(name);
    }
    let unlisted: Vec<&String> = files.difference(&rows).collect();
    let missing: Vec<&String> = rows.difference(&files).collect();
    assert!(
        unlisted.is_empty(),
        "traces without a README row: {unlisted:?}"
    );
    assert!(
        missing.is_empty(),
        "README rows without a trace: {missing:?}"
    );
}

#[test]
fn readme_rows_are_parsed_by_their_first_cell() {
    let readme = "| File | x |\n|---|---|\n| `a-20261120.ptrace` | S2 |\nsome `b.ptrace` text\n";
    assert_eq!(
        listed(readme),
        BTreeSet::from(["a-20261120.ptrace".to_owned()])
    );
}
