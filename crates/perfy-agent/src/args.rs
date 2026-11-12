//! Command line of `perfy-agent` (architecture.md §6): the Run value starts `perfy-agent.exe --supervise`; the
//! supervisor starts `--worker`. Development and tests add `--pipe <name>` (a console host's pipe, never a
//! `Perfy.` name). Arguments are external input: every value is checked here.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

/// Which collector the agent talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The installed service on `Perfy.Agent.v1` (owner `NT SERVICE\Perfy`, PID of the running service).
    Service,
    /// A console host's pipe (`perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`), owned by the current user.
    Console(String),
}

impl Target {
    /// The pipe name.
    pub fn pipe(&self) -> &str {
        match self {
            Target::Service => perfy_ipc::name::AGENT_PIPE,
            Target::Console(name) => name,
        }
    }

    /// The single-instance mutex of the session: `Local\Perfy.Agent` for the service, `Local\<pipe name>` for a
    /// console host (so tests with their own pipes do not block each other or the installed agent).
    pub fn mutex(&self) -> String {
        match self {
            Target::Service => r"Local\Perfy.Agent".to_owned(),
            Target::Console(name) => format!(r"Local\{name}"),
        }
    }
}

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Version,
    Help,
    /// The parent loop the Run value starts. `replace` (`--replace`, the window's Start button, item 207): when
    /// another supervisor holds the session's mutex, ask it to close and take its place.
    Supervise {
        target: Target,
        replace: bool,
    },
    /// The worker the supervisor starts.
    Worker(Target),
    /// The read-only NVML probe (CP.1): writes its redacted JSON report to a new file at this absolute path.
    ProbeNvml(String),
    /// The read-only preflight (item 166): writes its JSON report to a new file at this path.
    Preflight(String),
}

/// The usage text.
pub const USAGE: &str = "usage: perfy-agent --supervise [--replace] [--pipe <console pipe>]
       perfy-agent --worker [--pipe <console pipe>]      (started by the supervisor)
       perfy-agent --probe-nvml <new file>                (NVIDIA: one read-only NVML report)
       perfy-agent --preflight <new file>                 (before installing: what Perfy would refuse here)
       perfy-agent --version | --help

The Run value starts the supervisor, which starts the worker and restarts it after a crash. With --replace, a
supervisor that finds another agent running in this session asks it to close, waits up to 10 s and takes its
place (Perfy's Start button: an agent the service does not list is not working). Without --pipe the
agent talks to the installed service (pipe Perfy.Agent.v1); --pipe names a development console host's pipe
(perfy-dev-<pid>-<random> or perfy-test-<uuid>). --probe-nvml loads nvml.dll through the verified loader, reads
every value of every NVIDIA GPU once and writes a redacted JSON report to a file that must not exist yet.
--preflight changes nothing: it writes the Windows build, the token, Perfy's verdict on each folder its service
and vendor loader check, and which GPU libraries exist, as a JSON report to a file that must not exist yet.";

/// A usage error with its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);

/// Parses the arguments after the program name.
pub fn parse(args: &[String]) -> Result<Command, UsageError> {
    let mut iter = args.iter();
    let first = match iter.next() {
        None => return Ok(Command::Help),
        Some(a) => a.as_str(),
    };
    let mode = match first {
        "--version" | "-V" => return no_more(iter, Command::Version),
        "--help" | "-h" => return no_more(iter, Command::Help),
        "--probe-nvml" => {
            let path = iter
                .next()
                .ok_or_else(|| UsageError("--probe-nvml needs a file path".to_owned()))?;
            return no_more(iter, Command::ProbeNvml(path.clone()));
        }
        "--preflight" => {
            let path = iter
                .next()
                .ok_or_else(|| UsageError("--preflight needs a file path".to_owned()))?;
            return no_more(iter, Command::Preflight(path.clone()));
        }
        "--supervise" => true,
        "--worker" => false,
        other => {
            return Err(UsageError(format!("unknown argument {other:?}")));
        }
    };
    let mut target = Target::Service;
    let mut replace = false;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--pipe" if target == Target::Service => {
                let name = iter
                    .next()
                    .ok_or_else(|| UsageError("--pipe needs a name".to_owned()))?;
                perfy_ipc::name::check_console_name(name)
                    .map_err(|e| UsageError(format!("--pipe {name:?}: {e}")))?;
                target = Target::Console(name.clone());
            }
            "--replace" if mode && !replace => replace = true,
            other => return Err(UsageError(format!("unexpected argument {other:?}"))),
        }
    }
    Ok(if mode {
        Command::Supervise { target, replace }
    } else {
        Command::Worker(target)
    })
}

fn no_more<'a>(
    mut rest: impl Iterator<Item = &'a String>,
    command: Command,
) -> Result<Command, UsageError> {
    match rest.next() {
        None => Ok(command),
        Some(extra) => Err(UsageError(format!("unexpected argument {extra:?}"))),
    }
}

/// The worker's command line for a target (the supervisor passes it).
pub fn worker_args(target: &Target) -> Vec<String> {
    let mut args = vec!["--worker".to_owned()];
    if let Target::Console(name) = target {
        args.push("--pipe".to_owned());
        args.push(name.clone());
    }
    args
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Command, UsageError> {
        parse(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn the_nvml_probe_takes_one_file() {
        assert_eq!(
            p(&["--probe-nvml", r"C:\out\nvml.json"]),
            Ok(Command::ProbeNvml(r"C:\out\nvml.json".to_owned()))
        );
        assert!(p(&["--probe-nvml"]).is_err());
        assert!(p(&["--probe-nvml", "a", "b"]).is_err());
    }

    #[test]
    fn the_preflight_takes_one_file() {
        assert_eq!(
            p(&["--preflight", r"C:\out\preflight.json"]),
            Ok(Command::Preflight(r"C:\out\preflight.json".to_owned()))
        );
        assert!(p(&["--preflight"]).is_err());
        assert!(p(&["--preflight", "a", "b"]).is_err());
    }

    #[test]
    fn modes_and_targets_parse() {
        assert_eq!(p(&[]), Ok(Command::Help));
        assert_eq!(p(&["--version"]), Ok(Command::Version));
        assert_eq!(
            p(&["--supervise"]),
            Ok(Command::Supervise {
                target: Target::Service,
                replace: false
            })
        );
        let name = "perfy-test-01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(
            p(&["--worker", "--pipe", name]),
            Ok(Command::Worker(Target::Console(name.to_owned())))
        );
        assert_eq!(
            parse(&worker_args(&Target::Console(name.to_owned()))),
            Ok(Command::Worker(Target::Console(name.to_owned())))
        );
        assert_eq!(
            parse(&worker_args(&Target::Service)),
            Ok(Command::Worker(Target::Service))
        );
    }

    #[test]
    fn production_names_and_stray_arguments_are_refused() {
        for bad in [
            &["--supervise", "--pipe", "Perfy.Agent.v1"][..],
            &["--supervise", "--pipe"],
            &[
                "--supervise",
                "--pipe",
                "perfy-dev-1-0123abcd",
                "--pipe",
                "perfy-dev-1-0123abcd",
            ],
            &["--supervise", "extra"],
            &["--version", "x"],
            &["--run"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }

    /// Item 207: `--replace` belongs to the supervisor, once, before or after `--pipe`.
    #[test]
    fn the_supervisor_takes_replace() {
        let name = "perfy-test-01234567-89ab-cdef-0123-456789abcdef";
        let console = |replace| {
            Ok(Command::Supervise {
                target: Target::Console(name.to_owned()),
                replace,
            })
        };
        assert_eq!(
            p(&["--supervise", "--replace"]),
            Ok(Command::Supervise {
                target: Target::Service,
                replace: true
            })
        );
        assert_eq!(
            p(&["--supervise", "--replace", "--pipe", name]),
            console(true)
        );
        assert_eq!(
            p(&["--supervise", "--pipe", name, "--replace"]),
            console(true)
        );
        assert_eq!(p(&["--supervise", "--pipe", name]), console(false));
        for bad in [
            &["--supervise", "--replace", "--replace"][..],
            &["--worker", "--replace"],
            &["--worker", "--pipe", name, "--replace"],
            &["--replace"],
            &["--replace", "--supervise"],
            &["--version", "--replace"],
            &["--supervise", "--replace=yes"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        // The worker never gets it: the supervisor starts the worker with the target only.
        assert!(!worker_args(&Target::Service).contains(&"--replace".to_owned()));
    }

    #[test]
    fn mutex_names_follow_the_target() {
        assert_eq!(Target::Service.mutex(), r"Local\Perfy.Agent");
        assert_eq!(
            Target::Console("perfy-dev-1-0123abcd".to_owned()).mutex(),
            r"Local\perfy-dev-1-0123abcd"
        );
    }
}
