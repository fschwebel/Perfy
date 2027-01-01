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
mod checklock;
mod checkout;
mod conversation;
mod docrefs;
mod elevnames;
mod envpins;
mod factdates;
mod facts;
mod gaterun;
mod gatescope;
mod gatestamp;
mod gitcmd;
mod graph;
mod hardening;
mod hwinfo;
mod icon;
mod index;
mod installs;
mod inventory;
mod json;
mod leak;
mod licence;
mod manifests;
mod msi;
mod msirecord;
mod notices;
mod noticetext;
mod pawnio;
mod pe;
mod perfycsv;
mod png;
mod powershell;
mod presentmon;
mod progpath;
mod pscache;
mod remap;
mod replay;
mod reportscrub;
#[cfg(test)]
mod scratch;
mod screenshots;
mod sha256;
mod snapshot;
mod stage;
mod targetcap;
mod textcheck;
mod tools;
mod toolset;
mod ustar;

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
  check      run the per-commit gate, 16 steps: environment pins, changelog, documents (what they point to
             exists), fmt, clippy, tests, doctests, graph, manifests, elevated test names, PowerShell checks,
             cargo deny, cargo vet, dependency count, leakcheck, licence; the quick steps first, then the steps and tests the changes need
             (--full: every step and test, the full tier included); one gate at a time per target directory
             (a second one is refused at once) and on the PC (a second one waits); --tree checks a copy of the
             changes in the sibling worktree <checkout>-gate, so the checkout can be edited meanwhile (one
             --tree per checkout at a time); a passing gate records what it checked (gate-stamp), unless
             the checked files changed while it ran; the PowerShell step is skipped when its
             inputs equal those of a passing run (--no-cache runs it)
  gate-stamp
             gate-stamp --check (the pre-commit hook): fail unless every staged change was checked by the
             last passing gate of this checkout, from the same HEAD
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
             facts --dates: every fact built into Perfy that stops counting on a day, with that day, what
             Perfy does after it and how to refresh it
  graph      check that each binary links only the crates on its allow-list
  manifests  build the binaries and check their embedded application manifests
  msi        build, validate and lint the per-machine package (target/msi/perfy-<version>-x64.msi):
             msi [--version x.y.z] [--bless] [--accept-ended <text>]...; with --version, CHANGELOG.md must
             have an entry for it; names the built-in facts that end within 60 days (facts --dates) and refuses
             a package with one that has ended, unless --accept-ended gives a part of its name
  hardening  build release binaries, check hardening flags and imported DLLs, check the elevated
             tests' source and record each release test binary's hash with its commit
             (target/hardening/<file>.names.json, which stage requires)
             (--list-imports prints every import; --rmsdk-probe builds and checks only the staged
             rm_probe.exe with feature rmsdk, PERFY_RMSDK_DIR set, and prints its SHA-256)
  icon       build assets/icon/perfy.ico, perfy.res and perfy-64.rgba from the committed
             PNG rasters (--check only compares)
  help       show this message
  leakcheck  fail if a machine or user identifier, or a private term (listed outside the repository in
             %LOCALAPPDATA%\\Perfy-dev\\private-terms.txt), appears in a tracked or staged file, or in a changed or
             new one not staged yet; leakcheck
             --artefacts <file or folder>...: the same check over build artefacts (SG6-10), a package also
             stream by stream and its cabinets expanded (work folder target/leakcheck); leakcheck --message
             <file>: the same check over a commit message
  licence    scan tracked files for vendor headers, binaries, licence notices and
             control characters in text files (BC-38), and compare THIRD-PARTY-NOTICES.txt with what the
             package ships; licence --notices: write that file again (after a dependency change)
  screenshots
             render the README screenshots of the UI (one per main page, 1280 px wide, synthetic data):
             screenshots [--theme dark|light] [--out <dir>] (default dark, docs/screenshots)
             screenshots --gallery [--only <text>] [--out <dir>]: the UI review gallery (every page
             and state, dark and light, four sizes, synthetic data) into target/ui-review (not committed);
             <dir>: relative to the repository root, or absolute with its drive
  scrub      replace this machine's and its user's identifiers in the given files (fixtures):
             scrub [--report] [--check] <file>...; --report: each file is a hardware report (perfy report
             --hardware, format 1 or 2), refused when it is not one, was written with --no-redact or holds a
             part its writer did not write (UTF-16 text, raw control characters, a second report), and the
             tester's UUIDs, MAC addresses, SIDs, e-mail addresses, profile paths, default computer names and
             serial numbers are replaced too; --check: writes nothing, fails on any identifier found (by
             line and class, never the value); the private terms are not read (the leak check finds them)
  snapshot   publish a release on the github-snapshot branch as one commit on top of the previous
             snapshot, with the tree of HEAD or of --commit (docs/dev/publishing.md, DEC-156):
             snapshot [--commit <rev>] [--version x.y.z] [--dry-run]; needs a clean working tree, scans
             the tree (leakcheck, licence), copies the previous snapshot's author and committer (GitHub
             noreply addresses only), never pushes: it prints the push command, which the user runs.
             snapshot --replay [--dry-run] [--start <rev>]: publish each main commit after
             refs/perfy/published (first-parent chain to HEAD, which must be main, no merge) as one commit on
             github-snapshot:
             the main commit's tree and message, the previous snapshot's identity, both dates 12:00:00
             +0000 of the UTC day of its author date; checks each message and changed file (leakcheck,
             licence) and the final tree before writing anything, then moves the branch and the ref in
             one transaction. --start <rev> sets the ref once, when github-snapshot has the tree of
             <rev>; --dry-run lists the commits and dates, runs the checks and writes nothing
  stage     build a staged admin bundle and print the bootstrap:
             stage <step> [--payload <file>=<audited sha256>]...; a perfy_elevated_tests payload
             needs its hardening record from the current commit
  tools      build-time tools, the bundled PresentMon executable and the pinned PawnIO modules, outside
             the repository (DEC-83, DEC-95, M9.1): tools wix-verify | wix-fetch | presentmon-verify |
             presentmon-fetch | pawnio-modules-verify | pawnio-modules-fetch
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Item 512 (BC-3293): never act on another worktree's repository through a shared target folder.
    if !matches!(
        args.first().map(String::as_str),
        None | Some("help" | "-h" | "--help")
    ) {
        let refused = match std::env::current_dir() {
            Ok(cwd) => checkout::same_checkout(&repo_root(), &cwd).err(),
            Err(e) => Some(format!("cannot read the current folder: {e}")),
        };
        if let Some(reason) = refused {
            eprintln!("xtask: {reason}");
            return ExitCode::from(2);
        }
    }
    match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("bench-format") => {
            status(envpins::require_clean("bench-format") && benchformat::run(&args[1..]))
        }
        Some("changelog") => status(changelog::run(&args[1..])),
        Some("check") => status(check::run(&args[1..])),
        Some("gate-stamp") => status(gatestamp::run(&args[1..])),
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
            Some("--message") => match &args[2..] {
                [file] => report(
                    "leakcheck",
                    leak::leakcheck_message(std::path::Path::new(file)),
                ),
                _ => report(
                    "leakcheck",
                    vec!["--message needs exactly one file".to_owned()],
                ),
            },
            Some(other) => report("leakcheck", vec![format!("unknown option {other:?}")]),
            None => report("leakcheck", leak::leakcheck(&repo_root())),
        }),
        Some("licence") => match &args[1..] {
            [] => status(report("licence", licence::problems(&repo_root()))),
            [option] if option == "--notices" => status(report(
                "licence",
                notices::write(&repo_root()).err().into_iter().collect(),
            )),
            other => status(report(
                "licence",
                vec![format!("unknown arguments {other:?} (only --notices)")],
            )),
        },
        Some("scrub") => status(leak::scrub(&args[1..])),
        Some("screenshots") => {
            status(envpins::require_clean("screenshots") && screenshots::run(&args[1..]))
        }
        Some("snapshot") => status(snapshot::run(&args[1..])),
        Some("stage") => status(envpins::require_clean("stage") && stage::run(&args[1..])),
        Some("tools") => status(tools::run(&args[1..])),
        Some("msi") => status(envpins::require_clean("msi") && msi::run(&args[1..])),
        Some("hardening") if args.get(1).is_some_and(|a| a == "--rmsdk-probe") => {
            status(envpins::require_clean("hardening") && hardening::rmsdk_probe())
        }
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
