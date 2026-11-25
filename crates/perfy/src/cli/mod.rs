//! The command-line clients of `perfy.exe` (docs/design/ui.md §1, advisor.md §7): each talks to the collector
//! over the UI pipe with the client kind `Cli`, like the window, and never opens the database.
//!
//! - `perfy mark start|stop <label>`: a mark (ipc.md §6.2).
//! - `perfy run [--workload render] --label <label> -- <command> [<argument>...]`: marks around a command, with
//!   its wall time, exit code and the CPU time of its process tree, which counts as BUILD or RENDER ([`run`]).
//! - `perfy report`: the Markdown report, written by the client, redacted by default ([`report`]).
//! - `perfy report --hardware`: the Markdown report of this computer's hardware support, sources and inventory,
//!   for an issue, redacted by default ([`hwreport`]).
//! - `perfy export`: the stored series of a window as CSV ([`export`]).
//!
//! `--pipe <name>` selects a console host (`perfy-dev-*`, `perfy-test-*`) in debug builds only; release builds
//! connect to the installed service's pipe with its owner and PID checks. Text from the server is printed
//! through `perfy_model::sanitize`.

pub mod export;
pub mod hwchip;
pub mod hwfiles;
pub mod hwreadings;
pub mod hwreport;
pub mod mark;
pub mod redact;
pub mod report;
pub mod run;

use crate::ui::source::pipe::{Endpoint, REQUEST_TIMEOUT};
use perfy_ipc::client::Client;
use perfy_wire::ui::{ClientKind, Reply, Request};
use std::process::ExitCode;

pub const USAGE: &str = "\
Usage:
  perfy                       open the window (as the Start-menu shortcut does)
  perfy ui                    open the window; at most one per user and session: a second start brings
                              the open window to the front instead
  perfy mark start <label>    record the start of a labelled period (a benchmark, a test run)
  perfy mark stop <label>     record its end
  perfy run [--workload render] --label <label> -- <command> [<argument>...]
                              run a command between a start and a stop mark, and record its wall time,
                              exit code and the CPU time of its process tree; exits with the command's code;
                              its processes count as Compiling, or as Rendering with --workload render
  perfy report [--out <file>] [--no-redact] [--at <utc>]
                              a Markdown report: day-0 checks, advice per workload, changes and runs,
                              redacted by default (user and computer names, profile paths, e-mail addresses,
                              SIDs, UUIDs, MAC addresses, interface aliases), but it names the programs it
                              advises on: read it before you share it, and use --hardware for an issue;
                              --out writes a new file, else standard output
  perfy report --hardware [--out <file>] [--no-redact]
                              a Markdown report of this computer's hardware for an issue: the Hardware
                              support rows, each source's status and read counts, vendor runtime versions and
                              the hardware inventory; redacted by default, with no program names
  perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]
                              the stored series of a window (at most one day, raw data: kept 1 to 30
                              days or forever by the history size in Settings) as
                              CSV: utc,metric,entity,source,unit,value,text, one row per sample, invariant
                              number format; entities without serial numbers; --out writes a new file
  perfy --version
  perfy --help

Labels: 1 to 64 ASCII letters, digits, spaces and -_.:+ (no leading or trailing space).
Debug builds also take --pipe <name> to talk to a console host (perfy-dev-*, perfy-test-*).
At most 10 marks and annotations per minute are stored per account.
";

/// Exit code of a usage error.
pub const USAGE_ERROR: u8 = 2;

/// Runs a command-line client when `args` (without the program name) names one; `None` for the others.
pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    let first = args.first().map(String::as_str)?;
    let rest = args.get(1..).unwrap_or_default();
    match first {
        "--help" | "-h" | "help" => {
            print!("{USAGE}");
            Some(ExitCode::SUCCESS)
        }
        "mark" => Some(mark::main(rest)),
        "run" => Some(run::main(rest)),
        "report" => Some(report::main(rest)),
        "export" => Some(export::main(rest)),
        _ => None,
    }
}

/// A usage error: the message on standard error, exit code 2.
pub fn usage(command: &str, message: &str) -> ExitCode {
    eprintln!(
        "perfy {command}: {}\n(run perfy --help for the usage)",
        perfy_model::sanitize::text(message, 512)
    );
    ExitCode::from(USAGE_ERROR)
}

/// The pipe endpoint: the installed service, or a console host given with `--pipe` in debug builds.
pub fn endpoint(pipe: Option<&str>) -> Result<Endpoint, String> {
    match pipe {
        None => Ok(Endpoint::service()),
        Some(name) if cfg!(debug_assertions) => Endpoint::console(name),
        Some(_) => Err("--pipe is available in debug builds only".to_owned()),
    }
}

/// Connects as a command-line client and sends one request; the error is display-safe.
pub fn request(endpoint: &Endpoint, request: Request) -> Result<Reply, String> {
    request_client(endpoint, request)
        .map_err(|e| crate::ui::source::SourceError::from(e).to_string())
}

/// [`request`] with the client's own error (its server refusal can be inspected; not display-safe).
pub fn request_client(
    endpoint: &Endpoint,
    request: Request,
) -> Result<Reply, perfy_ipc::client::ClientError> {
    let mut client = Client::connect(
        &endpoint.name,
        &endpoint.check,
        ClientKind::Cli,
        REQUEST_TIMEOUT,
    )?;
    client.request(request, REQUEST_TIMEOUT)
}
