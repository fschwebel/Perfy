//! Developer automation for Perfy.
//!
//! `xtask` uses the standard library only: it must not widen the supply chain of the project.

#![forbid(unsafe_code)]

mod adlxref;
mod artifacts;
mod benchformat;
mod boards;
mod calibrate;
mod cfb;
mod changelog;
mod check;
mod envpins;
mod facts;
mod gitcmd;
mod graph;
mod hardening;
mod hwinfo;
mod icon;
mod index;
mod inventory;
mod json;
mod leak;
mod licence;
mod manifests;
mod msi;
mod msirecord;
mod pawnio;
mod pe;
mod perfycsv;
mod png;
mod powershell;
mod presentmon;
mod remap;
mod screenshots;
mod sha256;
mod stage;
mod textcheck;
mod tools;
mod ustar;
mod vcredist;

use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  bench-format
             replay lossless capture traces through the store's writer and report what the format
             costs against the storage targets (M2c): bench-format [--from-capture [--include-newest]]
             [--out <dir>] [<trace or folder>...] (default target/captures/m2c, report in
             target/bench-format/bench-format.md)
  calibrate  from the scenario results (scripts/dev/scenarios.ps1): a proposal for the [P] thresholds
             from run A, never applied by itself (calibrate [--runs <dir>] [--run A] [--vram-gib <n>]
             [--out <file>]), or the run-B acceptance (calibrate --accept [--runs <dir>])
  changelog  draft the next CHANGELOG.md entry from the commits since the previous release
             (docs/dev/releases.tsv): changelog --draft [--version x.y.z] [--since <commit>]
  check      run the per-commit gate (fmt, clippy, tests, doctests, graph, manifests,
             environment pins, PowerShell checks)
  compare-hwinfo
             compare Perfy's series (a perfy export CSV) with an HWiNFO sensor log, pair by pair
             (xtask/src/hwinfo_map.txt): compare-hwinfo <hwinfo.csv> --perfy <export.csv> [--from <utc>]
             [--to <utc>] [--tz europe|utc|+hh:mm] [--date-order auto|dmy|mdy|ymd] [--bucket <s>]
             [--map <table>] [--out <report.md>] | compare-hwinfo <hwinfo.csv> --list-columns
  facts      build the facts files of DEC-113 from the TSVs of scripts/dev/facts: the OEM system BIOS facts
             crates/perfy-analyze/data/oem.tsv and the retail board facts .../data/boards.tsv:
             facts [--in <dir>] [--out <file>] [--boards-in <dir>] [--boards-out <file>]
             [--as-of <Vendor>=<yyyy-mm-dd>]... (default inputs target/facts/oem/<vendor>/<vendor>.tsv and
             target/facts/boards/<vendor>/<vendor>.tsv or target/facts/gigabyte/gigabyte.tsv, with as_of.txt
             or --as-of; a vendor without input keeps its rows)
  graph      check that each binary links only the crates on its allow-list
  manifests  build the binaries and check their embedded application manifests
  msi        build, validate and lint the per-machine package (target/msi/perfy-<version>-x64.msi):
             msi [--version x.y.z] [--bless]; with --version, CHANGELOG.md must have an entry for it
  hardening  build release binaries and check hardening flags and imported DLLs
             (--list-imports prints every import)
  icon       build assets/icon/perfy.ico, perfy.res and perfy-64.rgba from the committed
             PNG rasters (--check only compares)
  help       show this message
  leakcheck  fail if a machine or user identifier appears in a tracked or staged file; leakcheck --artefacts
             <file or folder>...: the same check over build artefacts (SG6-10), a package also stream by
             stream and its cabinets expanded (work folder target/leakcheck)
  licence    scan tracked files for vendor headers, binaries, licence notices and
             control characters in text files (BC-38)
  screenshots
             render the README screenshots of the UI (one per main page, 1600x1000, synthetic data):
             screenshots [--theme dark|light] [--out <dir>] (default dark, docs/screenshots)
             screenshots --gallery [--only <text>] [--out <dir>]: the UI review gallery (every page
             and state, dark and light, four sizes, synthetic data) into target/ui-review (not committed)
  scrub      replace machine and user identifiers in the given files (fixtures)
  stage      build a staged admin bundle and print the bootstrap:
             stage <step> [--payload <file>=<audited sha256>]...
  tools      build-time tools, the bundled PresentMon executable and the pinned PawnIO modules, outside
             the repository (DEC-83, DEC-95, M9.1): tools wix-verify | wix-fetch | presentmon-verify |
             presentmon-fetch | pawnio-modules-verify | pawnio-modules-fetch
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("bench-format") => {
            status(envpins::require_clean("bench-format") && benchformat::run(&args[1..]))
        }
        Some("changelog") => status(changelog::run(&args[1..])),
        Some("check") => status(check::run()),
        Some("graph") => status(graph::run()),
        Some("facts") => status(facts::run(&args[1..], &repo_root())),
        Some("compare-hwinfo") => ExitCode::from(hwinfo::run(&args[1..])),
        Some("calibrate") => ExitCode::from(calibrate::run(&args[1..])),
        Some("manifests") => status(envpins::require_clean("manifests") && manifests::run()),
        Some("icon") => status(icon::run(&args[1..], &repo_root())),
        Some("leakcheck") => status(match args.get(1).map(String::as_str) {
            Some("--artefacts") => {
                let paths: Vec<std::path::PathBuf> = args[2..].iter().map(Into::into).collect();
                report("leakcheck", leak::leakcheck_artefacts(&repo_root(), &paths))
            }
            Some(other) => report("leakcheck", vec![format!("unknown option {other:?}")]),
            None => report("leakcheck", leak::leakcheck(&repo_root())),
        }),
        Some("licence") => status(report("licence", licence::problems(&repo_root()))),
        Some("scrub") => status(leak::scrub(&args[1..])),
        Some("screenshots") => {
            status(envpins::require_clean("screenshots") && screenshots::run(&args[1..]))
        }
        Some("stage") => status(envpins::require_clean("stage") && stage::run(&args[1..])),
        Some("tools") => status(tools::run(&args[1..])),
        Some("msi") => status(envpins::require_clean("msi") && msi::run(&args[1..])),
        Some("hardening") => status(
            envpins::require_clean("hardening")
                && hardening::run(args.iter().any(|a| a == "--list-imports")),
        ),
        Some(other) => {
            eprintln!("xtask: unknown command {other:?}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

pub fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the repository root")
        .to_path_buf()
}

fn report(name: &str, problems: Vec<String>) -> bool {
    for p in &problems {
        eprintln!("{name}: {p}");
    }
    if problems.is_empty() {
        println!("{name}: ok");
    }
    problems.is_empty()
}

fn status(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
