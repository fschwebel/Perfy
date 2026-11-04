//! Golden byte snapshots of example traces, in `tests/golden/trace-<name>.hex`. `PERFY_BLESS=1` rewrites
//! the current version's ones; any change is a format change and needs a new `FORMAT_VERSION`. Older files are never
//! rewritten: they pin that old traces stay readable (version 1: `trace-empty.hex` and `trace-small.hex`,
//! written by M2a.R1; version 2: `trace-v2-*.hex`, M2a.40; version 3: `trace-v3-*.hex`, M8.12; version 4:
//! `trace-v4-*.hex`, M8.13; version 5: `trace-v5-*.hex`, M8.19; version 6: `trace-v6-*.hex`, DEC-99 item 4).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::metrics;
use perfy_replay::trace::{FORMAT_VERSION, Trace, TraceReader};
use perfy_testkit::golden;
use std::path::{Path, PathBuf};

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/trace-{name}.hex"))
}

/// The bytes of a hex dump written by `golden::hex_dump`.
fn hex_bytes(path: &Path) -> Vec<u8> {
    let text = std::fs::read_to_string(path).expect("golden file");
    text.lines()
        .flat_map(|line| line.split_whitespace().skip(1))
        .map(|b| u8::from_str_radix(b, 16).expect("hex byte"))
        .collect()
}

#[test]
fn example_traces_match_their_golden_bytes() {
    for (name, trace) in [
        ("v6-empty", fixtures::empty()),
        ("v6-processes", fixtures::with_run()),
    ] {
        let bytes = trace.to_bytes().expect("encodes");
        golden::assert_bytes(&golden_path(name), &bytes);
        assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), trace, "{name}");
    }
}

/// Version 1 traces still read, and are written again as the current version: the same bytes but the
/// version.
#[test]
fn version_1_goldens_still_read() {
    for (name, trace) in [("empty", fixtures::empty()), ("small", fixtures::small())] {
        let v1 = hex_bytes(&golden_path(name));
        assert_eq!(
            TraceReader::new(&v1[..]).expect("header").version(),
            1,
            "{name}"
        );
        assert_eq!(Trace::from_bytes(&v1).expect("decodes"), trace, "{name}");
        let mut again = v1.clone();
        again[fixtures::VERSION_OFFSET] = FORMAT_VERSION as u8;
        assert_eq!(trace.to_bytes().expect("encodes"), again, "{name}");
    }
}

/// Version 2 to 5 traces still read (version 2 rows have no GPU data, version 3 records no foreground, version 4
/// rows no session, version 5 rows no `perfy run` flag),
/// and are written again in the layout of the current version.
#[test]
fn version_2_to_5_goldens_still_read() {
    for (version, name, trace) in [
        (2, "v2-empty", fixtures::empty()),
        (2, "v2-processes", fixtures::with_processes()),
        (3, "v3-empty", fixtures::empty()),
        (3, "v3-processes", fixtures::with_gpu()),
        (4, "v4-empty", fixtures::empty()),
        (4, "v4-processes", fixtures::with_foreground()),
        (5, "v5-empty", fixtures::empty()),
        (5, "v5-processes", fixtures::with_session()),
    ] {
        let old = hex_bytes(&golden_path(name));
        assert_eq!(
            TraceReader::new(&old[..]).expect("header").version(),
            version,
            "{name}"
        );
        assert_eq!(Trace::from_bytes(&old).expect("decodes"), trace, "{name}");
        assert_eq!(
            old,
            fixtures::raw_trace_version(version, &trace.header, &trace.frames, &trace.processes),
            "{name}: the layout of its version"
        );
        assert_eq!(
            trace.to_bytes().expect("encodes"),
            fixtures::raw_trace_version(
                FORMAT_VERSION,
                &trace.header,
                &trace.frames,
                &trace.processes
            ),
            "{name}"
        );
    }
}

/// The example traces name their series as the providers do (docs/design/metrics.md).
#[test]
fn example_trace_series_are_in_the_catalogue() {
    for s in &fixtures::small().header.series {
        if let Err(e) = metrics::check(&s.desc) {
            panic!("{e}");
        }
    }
}
