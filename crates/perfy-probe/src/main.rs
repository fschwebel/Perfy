//! `perfy-probe`: the M0b native capability probe (docs/design/sensors.md section 13).
//!
//! Calls every collector-placed source once and writes one JSON result per source (source, ok, error
//! code, duration in ms, value ranges and facts). Run as the user now (M0b.2) and, after gate SG1, as
//! the real virtual account `NT SERVICE\Perfy` (M0b.5). `--mitigations` first applies the collector's
//! process mitigation policies, so that a second run shows which sources still work under them.
//!
//! Output contains no serial number, UUID, MAC address, user or computer name, non-well-known SID or
//! profile path: the probe does not read them, and every string passes through the redactor.
//!
//! Allowed dependencies: perfy-win (and through it windows-sys / windows-link); perfy-model.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

mod json;
mod probes;
mod redact;

use json::{Json, obj};
use probes::Phase;
use redact::Redactor;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const USAGE: &str = "\
perfy-probe: run every native collector source once and write the results as JSON

usage: perfy-probe [--out <file>] [--label <name>] [--mitigations] [--interval-ms <n>]
                   [--redact <name>]... [--drop-privileges] [--service]

  --out <file>        write the JSON document to the new file <file>, an absolute path; an existing
                      file, link or junction is refused (default: standard output)
  --label <name>      run label recorded in the document ([A-Za-z0-9._-], at most 64 characters)
  --mitigations       apply the collector's process mitigation policies before probing
  --interval-ms <n>   wait between the two PDH collections (100-5000, default 1000)
  --redact <name>     also redact this name (the interactive user's account, domain or profile folder
                      name when the probe runs as SYSTEM or a service account); at most 8
  --drop-privileges   remove every privilege except SeChangeNotifyPrivilege first (the production
                      privilege set, when started as SYSTEM from a staged task)
  --service           run as the service `Perfy` started by the SCM (needs --out); M0b.5 only
  --help, --version
";

/// Name of the temporary M0b.5 probe service (`NT SERVICE\Perfy`).
const SERVICE_NAME: &str = "Perfy";
/// Service-specific exit codes of `--service` runs.
const EXIT_WRITE_FAILED: u32 = 3;
const EXIT_PRIVILEGES: u32 = 4;

#[derive(Debug, PartialEq, Eq)]
struct Args {
    out: Option<String>,
    label: String,
    mitigations: bool,
    interval_ms: u64,
    redact: Vec<String>,
    drop_privileges: bool,
    service: bool,
}

/// Most `--redact` names accepted.
const MAX_REDACT: usize = 8;

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Args>, String> {
    let mut parsed = Args {
        out: None,
        label: "user".to_owned(),
        mitigations: false,
        interval_ms: 1000,
        redact: Vec::new(),
        drop_privileges: false,
        service: false,
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "--version" => {
                println!("perfy-probe {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--mitigations" => parsed.mitigations = true,
            "--drop-privileges" => parsed.drop_privileges = true,
            "--service" => parsed.service = true,
            "--out" => parsed.out = Some(it.next().ok_or("--out needs a file name")?),
            "--label" => {
                let l = it.next().ok_or("--label needs a value")?;
                let valid = !l.is_empty()
                    && l.len() <= 64
                    && l.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c));
                if !valid {
                    return Err("--label accepts [A-Za-z0-9._-], at most 64 characters".to_owned());
                }
                parsed.label = l;
            }
            "--interval-ms" => {
                let v = it.next().ok_or("--interval-ms needs a value")?;
                parsed.interval_ms = v
                    .parse()
                    .ok()
                    .filter(|n| (100..=5000).contains(n))
                    .ok_or("--interval-ms accepts 100 to 5000")?;
            }
            "--redact" => {
                let name = it.next().ok_or("--redact needs a name")?;
                let valid = !name.trim().is_empty()
                    && name.chars().count() <= 128
                    && !name.chars().any(char::is_control);
                if !valid || parsed.redact.len() >= MAX_REDACT {
                    return Err(format!(
                        "--redact accepts at most {MAX_REDACT} names of 1 to 128 printable characters"
                    ));
                }
                parsed.redact.push(name);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if parsed.service && parsed.out.is_none() {
        return Err("--service needs --out (a service has no console)".to_owned());
    }
    Ok(Some(parsed))
}

/// `true` when the run is privileged, so that PDH must not load Perflib provider DLLs (SG1-F15):
/// `--drop-privileges` (the SYSTEM task run), or this process's token as [`privileged_token`] reads it.
fn privileged(args: &Args) -> bool {
    args.drop_privileges || privileged_token(perfy_win::token::process_is_privileged())
}

/// The probe's policy over the shared rule (`perfy_win::token::is_privileged`, BC-2401: user SYSTEM or an
/// enabled Administrators group): a token that cannot be read is privileged (fail closed), so PDH stays
/// provider-free.
fn privileged_token(token: perfy_win::Result<bool>) -> bool {
    token.unwrap_or(true)
}

/// The JSON document of one run.
fn document(
    args: &Args,
    removed: &[String],
    provider_free: bool,
    results: &[probes::ProbeResult],
) -> Json {
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let ok = results.iter().filter(|r| r.ok).count();
    obj([
        ("schema", "perfy-probe/1".into()),
        ("probe_version", env!("CARGO_PKG_VERSION").into()),
        ("label", args.label.as_str().into()),
        (
            "phase",
            if args.mitigations {
                "mitigated"
            } else {
                "baseline"
            }
            .into(),
        ),
        (
            "mode",
            if args.service { "service" } else { "process" }.into(),
        ),
        (
            "privileges_removed",
            Json::Arr(removed.iter().map(|n| n.as_str().into()).collect()),
        ),
        ("pdh_provider_free", provider_free.into()),
        ("unix_time_s", unix.into()),
        ("results_ok", ok.into()),
        ("results_failed", (results.len() - ok).into()),
        (
            "results",
            Json::Arr(results.iter().map(probes::ProbeResult::to_json).collect()),
        ),
    ])
}

/// The arguments of a `--service` run, for the service function (which takes no context).
static SERVICE_ARGS: std::sync::OnceLock<Args> = std::sync::OnceLock::new();

/// Runs the probe once: optional privilege removal (before anything else), the sources, then the
/// document to `--out` (create-new) or standard output. Returns the exit code.
fn execute(args: &Args) -> u32 {
    let mut removed = Vec::new();
    if args.drop_privileges {
        match perfy_win::privilege::remove_all_except(&[perfy_win::privilege::KEPT]) {
            Ok(names) => removed = names,
            Err(e) => {
                eprintln!("perfy-probe: cannot remove the privileges: {e}");
                return EXIT_PRIVILEGES;
            }
        }
    }
    let provider_free = privileged(args);
    let redactor = Redactor::from_environment_and(&args.redact);
    let mut results = Vec::new();
    let phase = if args.mitigations {
        results.extend(probes::apply_mitigations());
        Phase::Mitigated
    } else {
        Phase::Baseline
    };
    results.extend(probes::all_sources(
        phase,
        Duration::from_millis(args.interval_ms),
        provider_free,
    ));
    let text = json::to_string(
        &document(args, &removed, provider_free, &results),
        &redactor,
    );
    match &args.out {
        None => print!("{text}"),
        Some(path) => {
            // Create-new, no link following, final path checked (SG1-F05): the probe may run as SYSTEM
            // or as the service account.
            if let Err(e) = perfy_win::outfile::write_new(path, text.as_bytes()) {
                eprintln!("perfy-probe: cannot write the result file: {e}");
                return EXIT_WRITE_FAILED;
            }
            let failed = results.iter().filter(|r| !r.ok).count();
            eprintln!(
                "perfy-probe: {} results ({failed} failed) written",
                results.len()
            );
        }
    }
    0
}

/// The service function of `--service` (SG1-F17): one probe run, then the service stops with its
/// exit code. The probe takes a few seconds; a stop request before the run is honoured.
fn service_main(stop: &perfy_win::service::StopRequest) -> u32 {
    match SERVICE_ARGS.get() {
        Some(args) if !stop.requested() => execute(args),
        Some(_) => 0,
        None => 2,
    }
}

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("perfy-probe: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(a)) => a,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("perfy-probe: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let code = if args.service {
        let _ = SERVICE_ARGS.set(args);
        match perfy_win::service::run(SERVICE_NAME, service_main) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("perfy-probe: --service: {e}");
                return ExitCode::from(5);
            }
        }
    } else {
        execute(&args)
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Option<Args>, String> {
        parse_args(list.iter().map(|s| (*s).to_owned()))
    }

    /// SG1-F15 (BC-2401): the shared rule decides (its cases are tested in perfy-win); a token that cannot be read
    /// is privileged, so PDH stays provider-free (fail closed).
    #[test]
    fn an_unreadable_token_is_privileged_and_a_read_one_follows_the_rule() {
        assert!(privileged_token(Err(perfy_win::Error::win32(
            "OpenProcessToken",
            5
        ))));
        assert!(privileged_token(Ok(true)));
        assert!(!privileged_token(Ok(false)));
    }

    /// The tests run non-elevated (AGENTS.md section 3): this process's run is privileged only with
    /// `--drop-privileges`, which `privileged` takes from the arguments without removing anything.
    #[test]
    fn os_a_run_is_privileged_with_drop_privileges_only() {
        assert!(!privileged(&args(&[]).unwrap().unwrap()));
        assert!(privileged(&args(&["--drop-privileges"]).unwrap().unwrap()));
    }

    #[test]
    fn defaults_and_options() {
        let a = args(&[]).unwrap().unwrap();
        assert_eq!(
            (a.out, a.label.as_str(), a.mitigations, a.interval_ms),
            (None, "user", false, 1000)
        );
        let a = args(&[
            "--out",
            "r.json",
            "--label",
            "vaccount-558",
            "--mitigations",
            "--interval-ms",
            "250",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(a.out.as_deref(), Some("r.json"));
        assert_eq!(a.label, "vaccount-558");
        assert!(a.mitigations);
        assert_eq!(a.interval_ms, 250);
    }

    #[test]
    fn invalid_arguments_are_refused() {
        assert!(args(&["--label", "a b"]).is_err());
        assert!(args(&["--label", &"x".repeat(65)]).is_err());
        assert!(args(&["--interval-ms", "50"]).is_err());
        assert!(args(&["--out"]).is_err());
        assert!(args(&["--bogus"]).is_err());
        assert!(args(&["--redact"]).is_err());
        assert!(args(&["--redact", " "]).is_err());
        assert!(args(&["--redact", "a\nb"]).is_err());
        let nine: Vec<&str> = std::iter::repeat_n(["--redact", "name"], 9)
            .flatten()
            .collect();
        assert!(args(&nine).is_err());
    }

    /// Regression (SG1-F14): the interactive user's names reach the redactor as parameters.
    #[test]
    fn redact_names_are_collected() {
        let a = args(&["--redact", "Some User", "--redact", "DOMAIN"])
            .unwrap()
            .unwrap();
        assert_eq!(a.redact, ["Some User", "DOMAIN"]);
        let text =
            Redactor::from_environment_and(&a.redact).apply("user Some User of DOMAIN at home");
        assert_eq!(text, "user <redacted> of <redacted> at home");
    }

    /// Regression (SG1-F05): the result file is created new; an existing file is never overwritten.
    #[test]
    fn the_result_file_is_never_overwritten() {
        let dir = perfy_testkit::TestDir::new("probe-out");
        let path = dir.join("r.json");
        std::fs::write(&path, b"keep").unwrap();
        let err = perfy_win::outfile::write_new(path.to_str().unwrap(), b"{}").unwrap_err();
        assert_eq!(err, perfy_win::outfile::OutFileError::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    }

    #[test]
    fn document_header_counts_results() {
        let a = args(&["--label", "t"]).unwrap().unwrap();
        let ok = probes::run("a", Phase::Baseline, |_| Ok(()));
        let bad = probes::run("b", Phase::Baseline, |_| {
            Err(perfy_win::Error::win32("X", 5))
        });
        let text = json::to_string(&document(&a, &[], false, &[ok, bad]), &Redactor::new(&[]));
        assert!(json::is_valid(&text));
        assert!(text.contains("\"results_ok\": 1"));
        assert!(text.contains("\"results_failed\": 1"));
    }
}
