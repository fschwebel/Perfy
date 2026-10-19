//! `cargo xtask bench-format` (M2c, docs/design/storage.md §13): runs the `perfy-store` example `bench_format`
//! optimized, which replays lossless trace files through the real writer into scratch stores (one per
//! configuration) and writes `target/bench-format/bench-format.md`, a report of aggregates only (no image,
//! series or device name) that can be copied into the run record.
//!
//! Inputs: the given trace files or folders, else `target/captures/m2c`. `--from-capture` first copies the
//! finished trace files of the per-user capture (`%LOCALAPPDATA%\Perfy\capture\data\traces`, every
//! `capture-*.ptrace` except the newest, which the running host is writing) into `target/captures/m2c`; the
//! capture folder itself is only read. After the capture has ended (`runs.txt`: `end_time_reached`),
//! `--include-newest` copies the last file too. Captures and scratch stores stay under the gitignored `target/`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the finished capture files are copied, and the default input.
pub const CAPTURES: &str = "target/captures/m2c";
/// The scratch stores and the report.
pub const OUT: &str = "target/bench-format";

/// Parsed options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub from_capture: bool,
    pub include_newest: bool,
    pub out: PathBuf,
    pub inputs: Vec<PathBuf>,
}

/// `rel` (with `/` separators) under `root`, with native separators.
fn under(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c))
}

/// `[--from-capture [--include-newest]] [--out <dir>] [<trace or folder>...]`, relative paths from the repository root.
pub fn parse(root: &Path, args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        from_capture: false,
        include_newest: false,
        out: under(root, OUT),
        inputs: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from-capture" => options.from_capture = true,
            "--include-newest" => options.include_newest = true,
            "--out" => options.out = root.join(it.next().ok_or("--out needs a folder")?),
            other if other.starts_with("--") => return Err(format!("unknown argument {other:?}")),
            other => options.inputs.push(root.join(other)),
        }
    }
    if options.include_newest && !options.from_capture {
        return Err("--include-newest needs --from-capture".to_owned());
    }
    if options.inputs.is_empty() {
        options.inputs.push(under(root, CAPTURES));
    }
    Ok(options)
}

/// The finished capture files among `names`: every `capture-*.ptrace` except the newest by name (the capture
/// names its files by start time and sequence number, so the newest is the one being written), or every one
/// with `include_newest`.
pub fn finished(names: &[String], include_newest: bool) -> Vec<String> {
    let mut traces: Vec<String> = names
        .iter()
        .filter(|n| n.starts_with("capture-") && n.ends_with(".ptrace"))
        .cloned()
        .collect();
    traces.sort();
    if !include_newest {
        traces.pop();
    }
    traces
}

/// Copies the finished capture files that are not yet in `to` with the same size.
fn copy_finished(from: &Path, to: &Path, include_newest: bool) -> Result<usize, String> {
    let names: Vec<String> = std::fs::read_dir(from)
        .map_err(|e| format!("{}: {e}", from.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut copied = 0;
    for name in finished(&names, include_newest) {
        let src = from.join(&name);
        let dst = to.join(&name);
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
        if size(&dst).is_some() && size(&dst) == size(&src) {
            continue;
        }
        std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        copied += 1;
    }
    Ok(copied)
}

/// The cargo arguments that run the example.
pub fn cargo_args(options: &Options) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "--quiet",
        "--release",
        "--locked",
        "--offline",
        "-p",
        "perfy-store",
        "--example",
        "bench_format",
        "--",
        "--out",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(options.out.display().to_string());
    args.extend(options.inputs.iter().map(|p| p.display().to_string()));
    args
}

pub fn run(args: &[String]) -> bool {
    let root = crate::repo_root();
    let options = match parse(&root, args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("bench-format: {e}");
            return false;
        }
    };
    if options.from_capture {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            eprintln!("bench-format: LOCALAPPDATA is not set");
            return false;
        };
        let traces = PathBuf::from(local)
            .join("Perfy")
            .join("capture")
            .join("data")
            .join("traces");
        match copy_finished(&traces, &under(&root, CAPTURES), options.include_newest) {
            Ok(n) => println!("bench-format: {n} finished capture file(s) copied to {CAPTURES}"),
            Err(e) => {
                eprintln!("bench-format: {e}");
                return false;
            }
        }
    }
    let status = Command::new(env!("CARGO"))
        .args(cargo_args(&options))
        .current_dir(&root)
        .status();
    match status {
        Ok(s) if s.success() => true,
        Ok(s) => {
            eprintln!("bench-format: the example failed ({s})");
            false
        }
        Err(e) => {
            eprintln!("bench-format: cannot run cargo: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn defaults_read_the_copied_captures_into_target() {
        let root = Path::new("C:\\repo");
        let o = parse(root, &[]).expect("parse");
        assert!(!o.from_capture);
        assert_eq!(o.out, root.join("target").join("bench-format"));
        assert_eq!(
            o.inputs,
            vec![root.join("target").join("captures").join("m2c")]
        );
        let args = cargo_args(&o);
        assert!(args.contains(&"--release".to_owned()) && args.contains(&"--locked".to_owned()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("C:\\repo\\target\\captures\\m2c")
        );
    }

    #[test]
    fn inputs_and_options_are_parsed_and_unknown_options_refused() {
        let root = Path::new("C:\\repo");
        let o = parse(root, &s(&["--from-capture", "--out", "x", "a.ptrace"])).expect("parse");
        assert!(o.from_capture);
        assert_eq!(o.out, root.join("x"));
        assert_eq!(o.inputs, vec![root.join("a.ptrace")]);
        assert!(parse(root, &s(&["--fast"])).is_err());
        assert!(parse(root, &s(&["--out"])).is_err());
        assert!(parse(root, &s(&["--include-newest"])).is_err());
    }

    #[test]
    fn the_newest_capture_file_is_never_taken() {
        let names = s(&[
            "runs.txt",
            "capture-20261004T193035Z-002.ptrace",
            "capture-20261004T192220Z-001.ptrace",
            "capture-20261004T193035Z-001.ptrace",
            "other.ptrace",
        ]);
        assert_eq!(
            finished(&names, false),
            s(&[
                "capture-20261004T192220Z-001.ptrace",
                "capture-20261004T193035Z-001.ptrace",
            ])
        );
        assert!(finished(&s(&["capture-20261004T192220Z-001.ptrace"]), false).is_empty());
        assert_eq!(finished(&names, true).len(), 3);
    }
}
