//! Command-line parsing (standard library only).
//!
//! Grammar (see [`USAGE`]): `--version`, `--help`, the console host (`--console --data-dir <dir>
//! [--pipe <name>] [--source native|synthetic|none|replay:<trace>] [--replay-speed recorded|max]
//! [--record <trace> [--record-max-mb N]] [--lossless [--lossless-max-gb N]] [--until <UTC>] [--min-free-gb N]
//! [--interval-s N] [--duration-s N]`) and the read-only
//! queries (`query --data-dir <dir> series | now | stats | history <metric> [--entity <key>] [--minutes N]
//! [--end <UTC>] | top [--minutes N] [--by cpu|memory|io] [--end <UTC>] | advice [--end <UTC>] | timeline
//! [--minutes N] [--end <UTC>] [--per second|minute] | explain <UTC>`). Options take their value as the
//! next argument; every option may appear once. Anything else is a usage error (exit code 2).

use crate::format;
use perfy_model::time::Timestamp;
use std::path::PathBuf;

pub const USAGE: &str = "\
Usage:
  perfy-collector --version
  perfy-collector --help
  perfy-collector --console --data-dir <dir> [--pipe <name>] [--source native|synthetic|none|replay:<trace>]
                  [--replay-speed recorded|max] [--record <trace> [--record-max-mb <n>]]
                  [--lossless [--lossless-max-gb <n>]] [--until <utc>] [--min-free-gb <n>]
                  [--interval-s <n>] [--duration-s <n>] [--frame-target <pid>]
  perfy-collector --service
  perfy-collector query --data-dir <dir> series
  perfy-collector query --data-dir <dir> now
  perfy-collector query --data-dir <dir> history <metric> [--entity <key>] [--minutes <n>] [--end <utc>]
  perfy-collector query --data-dir <dir> top [--minutes <n>] [--by cpu|memory|io] [--end <utc>]
  perfy-collector query --data-dir <dir> timeline [--minutes <n>] [--per second|minute] [--end <utc>]
  perfy-collector query --data-dir <dir> explain <utc>
  perfy-collector query --data-dir <dir> stats
  perfy-collector query --data-dir <dir> advice [--end <utc>]
  perfy-collector query --data-dir <dir> compare (--a <utc>/<utc> --b <utc>/<utc> | --around <utc> [--days <n>])
                  [--workload <w> | --label <label>]
  perfy-collector doctor --data-dir <dir>
  perfy-collector diagnostics --data-dir <dir>
  perfy-collector migrate --data-dir <dir> [--dry-run]
  perfy-collector client --pipe <name> status | diagnostics | catalog | subscribe <n>
  perfy-collector client --pipe <name> query <metric> [--entity <key>] [--minutes <n>]

Console host (non-elevated development host):
  --data-dir <dir>   absolute path on a local drive; created if missing; must not be a reparse point
  --pipe <name>      serve the UI pipe \\\\.\\pipe\\<name>: perfy-dev-<pid>-<random hex> or perfy-test-<uuid>
                     (default: the environment variable PERFY_PIPE, else no pipe); names starting with
                     Perfy. are refused
  --broker-pipe <n>  read the Ryzen Master values (source rmsdk) from a console-host broker
                     (perfy-broker --console) on this pipe name, owned by the current user (same name rules)
  --source <s>       native (default): this machine's sensors; synthetic: two test series at 1 Hz;
                     none: no provider (tests); replay:<trace>: the frames and process rows of a trace
                     file, stored with their recorded UTC times (the data directory must hold no data at
                     or after the trace start); the host stops at the end of the trace, or keeps
                     serving --pipe until stopped
  --replay-speed <s> recorded (default): at the pace of the trace; max: as fast as the runtime takes it,
                     on a manual clock (deterministic)
  --record <trace>   also write the assembled frames (unquantized) and process rows to this new trace file
                     (never overwritten; by convention under target\\captures\\, scrubbed before any
                     commit)
  --record-max-mb <n> stop recording before the file exceeds n MB (1-1000000, default 1000)
  --lossless         also write every frame (unquantized) and its process rows to rotating trace files
                     <data-dir>\\traces\\capture-<start UTC>-NNN.ptrace of 256 MB each (native or synthetic
                     source; not with --record); each start and stop is appended to <data-dir>\\traces\\runs.txt
  --lossless-max-gb <n> stop when the data directory holds n GB, and refuse to start above it (1-100000,
                     default 20)
  --until <utc>      stop at this UTC time (YYYY-MM-DDTHH:MM:SSZ); started later, exit at once (code 0)
  --min-free-gb <n>  stop when the volume of the data directory has less than n GB free, and refuse to start
                     below it (1-100000)
  --frame-target <pid>
                     capture the frames of this process with the installed PresentMon (FrameTiming feature:
                     C:\\Program Files\\Perfy\\PresentMon-2.6.0-x64.exe, verified before every start; ETW
                     session Perfy_PM_<own pid>); needs Performance Log Users and --source native
  --interval-s <n>   seconds between two status lines (1-3600, default 5)
  --duration-s <n>   stop after this many seconds (default: run until stopped)
  Stop with Ctrl+C, Ctrl+Break, the line q on standard input, or by creating the file <data-dir>\\stop (while it
  exists the host exits at once with code 0). One host (console host or service) at a time per data directory
  (perfy.lock); migrate refuses while one runs.

Service (started by the service control manager as the installed service Perfy only; anywhere else it exits
with error 1063):
  --service          run as the service on C:\\ProgramData\\Perfy (data, logs, config.toml); never
                     creates or repairs anything

Queries (read-only; the database is opened with read-only flags):
  series             the series catalogue
  now                the latest sample of every series
  history <metric>   the series over the last minutes as a table and a sparkline
    --entity <key>   entity key (for example cpu/pkg0), required when several series match
    --minutes <n>    range length in minutes (1-525600, default 10)
    --end <utc>      end of the range, YYYY-MM-DDTHH:MM:SSZ (default: now)
  top                the processes (image names) using the most CPU, memory or I/O over the last minutes
    --minutes <n>    range length in minutes (1-525600, default 10)
    --by <r>         cpu (default): CPU time; memory: largest private bytes; io: bytes read and written
    --end <utc>      end of the range (default: now)
  timeline           the classifier's labels over the last minutes (state, limiter, workload, confidence,
                     tags), then the limiter episodes and workload sessions of the range
    --minutes <n>    range length in minutes (1-525600, default 10)
    --per <p>        second (runs of identical seconds; default up to 10 minutes) or minute (label rollups)
    --end <utc>      end of the range (default: now)
  explain <utc>      why the second at <utc> got its label: the classifier recomputed over the 300 s of
                     stored data before it, with every signal, threshold and rule (raw data: as long as
                     the history size in Settings says)
  stats              storage efficiency statistics
  advice             the day-0 advice D1-D19 from the last inventory snapshot, its change events and the stored
                     memory, disk and network telemetry, then the per-workload telemetry advice over the
                     classifier's labels of the last 30 days
    --end <utc>      evaluate as of this time (default: now)
  compare            two windows of workload sessions or perfy run runs: means with 95 % bootstrap intervals
                     over units, their differences, limiter shares and warnings when the windows are not comparable
    --a, --b <from>/<to>  the two windows (UTC times)
    --around <utc>   instead: the days before and after this time (a change event)
    --days <n>       days on each side of --around (1-365, default 7)
    --workload <w>   only the sessions of GAME, VR, BUILD, AI, VM, MEDIA, RENDER or OTHER
    --label <label>  the perfy run runs of this label instead of sessions

Doctor (read-only on the database; exit code 1 when a problem is found):
  doctor             the native providers' status (each started once, not elevated), the store's health
                     (quick_check, schema, efficiency), the last inventory snapshot, the collector's self-cost
                     over the last hour, and the gaps and events of the last 24 hours
  diagnostics        the database file and WAL sizes, the page size and the page and freelist counts
                     (exit code 0 when they were read)

Client of a console host's pipe (the server must be owned by the current user):
  status             service state and source statuses
  diagnostics        protocol, build, uptime, storage sizes and provider counters
  catalog            the series catalogue
  query <metric>     the series' envelope over the last minutes (--entity, --minutes as for history)
  subscribe <n>      the first n live frames (the live ring's backlog first)

Values are printed in SI units (GiB and MiB for memory, GB and MB for storage, degrees Celsius), with a
decimal point and UTC times.
";

/// Default seconds between two status lines of the console host.
pub const DEFAULT_INTERVAL_S: u64 = 5;
/// Default history range in minutes.
pub const DEFAULT_MINUTES: u64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Version,
    Help,
    Console(ConsoleArgs),
    /// `--service`: the SCM entry point ([`crate::service`]).
    Service,
    Query {
        data_dir: PathBuf,
        query: Query,
    },
    Doctor {
        data_dir: PathBuf,
    },
    /// `diagnostics`: the database's file sizes and page counts ([`crate::diagnostics_cmd`]).
    Diagnostics {
        data_dir: PathBuf,
    },
    /// `migrate`: moves the store of a data directory to this build's format ([`crate::migrate_cmd`]).
    Migrate {
        data_dir: PathBuf,
        dry_run: bool,
    },
    Client(ClientArgs),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleArgs {
    pub data_dir: PathBuf,
    /// The UI pipe name, already checked against the console-host name rules.
    pub pipe: Option<String>,
    /// `--broker-pipe <name>`: read the Ryzen Master values from a console-host broker on this pipe (M4b).
    pub broker_pipe: Option<String>,
    pub source: Source,
    pub interval_s: u64,
    pub duration_s: Option<u64>,
    /// `--record <trace>`: write the run to a trace file.
    pub record: Option<RecordArgs>,
    /// `--lossless`, `--until`, `--min-free-gb` ([`crate::capture`]).
    pub capture: crate::capture::CaptureArgs,
    /// `--frame-target <pid>`: capture this process's frames with the installed PresentMon (M8).
    pub frame_target: Option<u32>,
}

pub use crate::replay::record::RecordArgs;

/// Where the console host's samples come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The native providers of this machine.
    Native,
    /// No provider: the host runs the store only.
    None,
    /// Two deterministic test series at 1 Hz ([`crate::synthetic`]).
    Synthetic,
    /// The frames and process rows of a trace file ([`crate::replay`]).
    Replay(ReplayArgs),
}

/// `--source replay:<trace>` and `--replay-speed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayArgs {
    pub trace: PathBuf,
    pub speed: ReplaySpeed,
}

/// How fast a trace is replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaySpeed {
    /// At the pace of the trace, on a clock that starts at its first tick.
    Recorded,
    /// As fast as the runtime takes the ticks, on a manual clock.
    Max,
}

/// Checks a console-host pipe name (`--pipe` or `PERFY_PIPE`).
pub fn pipe_name(name: &str) -> Result<String, UsageError> {
    perfy_ipc::name::check_console_name(name)
        .map(|()| name.to_owned())
        .map_err(|e| UsageError(format!("pipe name {}: {e}", quoted(name))))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Series,
    Now,
    Stats,
    /// The day-0 advice as of `end` (default: the current time).
    Advice {
        end: Option<Timestamp>,
    },
    History(HistoryArgs),
    Top(TopArgs),
    Timeline(TimelineArgs),
    Explain(Timestamp),
    Compare(CompareArgs),
}

/// `query compare`: the two windows and how units are chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareArgs {
    pub windows: CompareWindows,
    pub workload: Option<perfy_analyze::workload::Workload>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareWindows {
    Explicit {
        a: (Timestamp, Timestamp),
        b: (Timestamp, Timestamp),
    },
    /// The `days` before and after `at`.
    Around { at: Timestamp, days: i64 },
}

/// Days on each side of `--around` by default.
pub const DEFAULT_COMPARE_DAYS: i64 = 7;

/// A `<from>/<to>` window of UTC times.
fn window(option: &str, v: &str) -> Result<(Timestamp, Timestamp), UsageError> {
    let bad = || {
        UsageError(format!(
            "{option} must be two UTC times like 2026-10-01T00:00:00Z/2026-10-02T00:00:00Z, not {}",
            quoted(v)
        ))
    };
    let (a, b) = v.split_once('/').ok_or_else(bad)?;
    let (a, b) = (
        format::parse_utc(a).ok_or_else(bad)?,
        format::parse_utc(b).ok_or_else(bad)?,
    );
    if a >= b {
        return Err(UsageError(format!("{option} must end after it starts")));
    }
    Ok((a, b))
}

fn parse_compare(p: &mut Parsed) -> Result<CompareArgs, UsageError> {
    let windows = match (p.take("--a"), p.take("--b"), p.take("--around")) {
        (Some(a), Some(b), None) => CompareWindows::Explicit {
            a: window("--a", &a)?,
            b: window("--b", &b)?,
        },
        (None, None, Some(at)) => CompareWindows::Around {
            at: format::parse_utc(&at).ok_or_else(|| {
                UsageError(format!(
                    "--around must be a UTC time like 2026-10-04T12:00:00Z, not {}",
                    quoted(&at)
                ))
            })?,
            days: match p.take("--days") {
                Some(v) => i64::try_from(number("--days", &v, 1, 365)?).unwrap_or(365),
                None => DEFAULT_COMPARE_DAYS,
            },
        },
        _ => {
            return Err(UsageError(
                "compare needs --a and --b, or --around".to_owned(),
            ));
        }
    };
    let workload = match p.take("--workload") {
        None => None,
        Some(w) => Some(
            perfy_analyze::workload::Workload::all()
                .iter()
                .copied()
                .find(|x| x.name().eq_ignore_ascii_case(&w))
                .ok_or_else(|| {
                    UsageError(format!(
                        // Item 447: from the parser's own list (RENDER was missing, DEC-172).
                        "--workload must be one of {}, not {}",
                        perfy_analyze::workload::Workload::all()
                            .iter()
                            .map(|x| x.name())
                            .collect::<Vec<_>>()
                            .join(", "),
                        quoted(&w)
                    ))
                })?,
        ),
    };
    let label = p.take("--label");
    if workload.is_some() && label.is_some() {
        return Err(UsageError(
            "--workload and --label cannot be combined".to_owned(),
        ));
    }
    Ok(CompareArgs {
        windows,
        workload,
        label,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineArgs {
    pub minutes: u64,
    /// `None`: per second up to 10 minutes, else per minute.
    pub per: Option<crate::timeline::Per>,
    /// End of the range; `None`: the current time.
    pub end: Option<Timestamp>,
}

/// The resource that orders `top`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopResource {
    Cpu,
    Memory,
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopArgs {
    pub minutes: u64,
    pub by: TopResource,
    /// End of the range; `None`: the current time.
    pub end: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryArgs {
    pub metric: String,
    pub entity: Option<String>,
    pub minutes: u64,
    /// End of the range; `None`: the current time.
    pub end: Option<Timestamp>,
}

/// `client --pipe <name> <request>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientArgs {
    pub pipe: String,
    pub request: ClientRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientRequest {
    Status,
    Diagnostics,
    Catalog,
    Query {
        metric: String,
        entity: Option<String>,
        minutes: u64,
    },
    Subscribe {
        frames: u64,
    },
}

/// A usage error: the message, printed before [`USAGE`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);

/// Debug formatting escapes control characters of user-supplied text before it is printed.
fn quoted(text: &str) -> String {
    format!("{text:?}")
}

/// Options and positional arguments of one command line, in order.
struct Parsed {
    options: Vec<(String, String)>,
    positional: Vec<String>,
}

/// Splits `args` into `--name value` pairs (only for names in `with_value`) and positional arguments.
fn split(args: &[String], with_value: &[&str]) -> Result<Parsed, UsageError> {
    let mut parsed = Parsed {
        options: Vec::new(),
        positional: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if with_value.contains(&arg.as_str()) {
            if parsed.options.iter().any(|(n, _)| n == arg) {
                return Err(UsageError(format!("{} is given twice", quoted(arg))));
            }
            let value = iter
                .next()
                .ok_or_else(|| UsageError(format!("{} needs a value", quoted(arg))))?;
            parsed.options.push((arg.clone(), value.clone()));
        } else if arg.starts_with('-') {
            return Err(UsageError(format!("unknown option {}", quoted(arg))));
        } else {
            parsed.positional.push(arg.clone());
        }
    }
    Ok(parsed)
}

impl Parsed {
    fn take(&mut self, name: &str) -> Option<String> {
        let i = self.options.iter().position(|(n, _)| n == name)?;
        Some(self.options.remove(i).1)
    }

    fn data_dir(&mut self) -> Result<PathBuf, UsageError> {
        self.take("--data-dir")
            .map(PathBuf::from)
            .ok_or_else(|| UsageError("--data-dir <dir> is required".to_owned()))
    }

    /// Fails if an option was accepted by [`split`] but is not valid for this command.
    fn finish(&self) -> Result<(), UsageError> {
        match self.options.first() {
            Some((name, _)) => Err(UsageError(format!("{} is not valid here", quoted(name)))),
            None => Ok(()),
        }
    }
}

fn number(name: &str, value: &str, min: u64, max: u64) -> Result<u64, UsageError> {
    match value.parse::<u64>() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(UsageError(format!(
            "{name} must be a whole number from {min} to {max}, not {}",
            quoted(value)
        ))),
    }
}

/// The `--minutes` and `--end` options of a range query.
fn range(p: &mut Parsed) -> Result<(u64, Option<Timestamp>), UsageError> {
    let minutes = match p.take("--minutes") {
        Some(v) => number("--minutes", &v, 1, 525_600)?,
        None => DEFAULT_MINUTES,
    };
    Ok((minutes, end(p)?))
}

/// The `--end` option: a UTC time.
fn end(p: &mut Parsed) -> Result<Option<Timestamp>, UsageError> {
    p.take("--end")
        .map(|v| {
            format::parse_utc(&v).ok_or_else(|| {
                UsageError(format!(
                    "--end must be a UTC time like 2026-10-04T12:00:00Z, not {}",
                    quoted(&v)
                ))
            })
        })
        .transpose()
}

/// Parses the arguments after the program name.
pub fn parse(args: &[String]) -> Result<Command, UsageError> {
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h") if args.len() <= 1 => Ok(Command::Help),
        Some("--version" | "-V") if args.len() == 1 => Ok(Command::Version),
        Some("--service") if args.len() == 1 => Ok(Command::Service),
        Some("query") => parse_query(&args[1..]),
        Some("client") => parse_client(&args[1..]),
        Some("doctor") => parse_doctor(&args[1..]).map(|data_dir| Command::Doctor { data_dir }),
        Some("diagnostics") => {
            parse_doctor(&args[1..]).map(|data_dir| Command::Diagnostics { data_dir })
        }
        Some("migrate") => parse_migrate(&args[1..]),
        _ if args.iter().any(|a| a == "--console") => parse_console(args),
        Some(other) => Err(UsageError(format!(
            "unknown command or option {}",
            quoted(other)
        ))),
        None => Ok(Command::Help),
    }
}

fn parse_console(args: &[String]) -> Result<Command, UsageError> {
    let mut lossless = false;
    let rest: Vec<String> = {
        let mut seen = false;
        let mut rest = Vec::new();
        for a in args {
            if a == "--console" && !seen {
                seen = true;
            } else if a == "--lossless" {
                if lossless {
                    return Err(UsageError(format!("{} is given twice", quoted(a))));
                }
                lossless = true;
            } else {
                rest.push(a.clone());
            }
        }
        rest
    };
    let mut p = split(
        &rest,
        &[
            "--data-dir",
            "--pipe",
            "--broker-pipe",
            "--source",
            "--replay-speed",
            "--record",
            "--record-max-mb",
            "--lossless-max-gb",
            "--until",
            "--min-free-gb",
            "--interval-s",
            "--duration-s",
            "--frame-target",
        ],
    )?;
    if let Some(extra) = p.positional.first() {
        return Err(UsageError(format!("unexpected argument {}", quoted(extra))));
    }
    let data_dir = p.data_dir()?;
    let pipe = p.take("--pipe").map(|n| pipe_name(&n)).transpose()?;
    let broker_pipe = p.take("--broker-pipe").map(|n| pipe_name(&n)).transpose()?;
    let speed = p
        .take("--replay-speed")
        .map(|v| match v.as_str() {
            "recorded" => Ok(ReplaySpeed::Recorded),
            "max" => Ok(ReplaySpeed::Max),
            other => Err(UsageError(format!(
                "--replay-speed must be recorded or max, not {}",
                quoted(other)
            ))),
        })
        .transpose()?;
    let source = match p.take("--source").as_deref() {
        None | Some("native") => Source::Native,
        Some("none") => Source::None,
        Some("synthetic") => Source::Synthetic,
        Some(other) if other.starts_with("replay:") => {
            let trace = other.get("replay:".len()..).unwrap_or_default();
            if trace.is_empty() {
                return Err(UsageError(
                    "--source replay:<trace> needs the path of a trace file".to_owned(),
                ));
            }
            Source::Replay(ReplayArgs {
                trace: PathBuf::from(trace),
                speed: speed.unwrap_or(ReplaySpeed::Recorded),
            })
        }
        Some(other) => {
            return Err(UsageError(format!(
                "--source must be native, synthetic, none or replay:<trace>, not {}",
                quoted(other)
            )));
        }
    };
    if speed.is_some() && !matches!(source, Source::Replay(_)) {
        return Err(UsageError(
            "--replay-speed is valid only with --source replay:<trace>".to_owned(),
        ));
    }
    let interval_s = match p.take("--interval-s") {
        Some(v) => number("--interval-s", &v, 1, 3600)?,
        None => DEFAULT_INTERVAL_S,
    };
    let duration_s = p
        .take("--duration-s")
        .map(|v| number("--duration-s", &v, 1, 366 * 86_400))
        .transpose()?;
    let max_mb = p
        .take("--record-max-mb")
        .map(|v| number("--record-max-mb", &v, 1, 1_000_000))
        .transpose()?;
    let record = match (p.take("--record"), max_mb) {
        (Some(path), max_mb) => Some(RecordArgs {
            path: PathBuf::from(path),
            max_bytes: max_mb
                .unwrap_or(crate::replay::record::DEFAULT_MAX_MB)
                .saturating_mul(1_000_000),
            rotate: false,
        }),
        (None, Some(_)) => {
            return Err(UsageError(
                "--record-max-mb is valid only with --record <trace>".to_owned(),
            ));
        }
        (None, None) => None,
    };
    let capture = capture_args(&mut p, lossless, &source, record.is_some())?;
    let frame_target = p
        .take("--frame-target")
        .map(|v| number("--frame-target", &v, 1, u64::from(u32::MAX)))
        .transpose()?
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX));
    if frame_target.is_some() && source != Source::Native {
        return Err(UsageError(
            "--frame-target is valid only with --source native".to_owned(),
        ));
    }
    p.finish()?;
    Ok(Command::Console(ConsoleArgs {
        data_dir,
        pipe,
        broker_pipe,
        source,
        interval_s,
        duration_s,
        record,
        capture,
        frame_target,
    }))
}

/// `--lossless [--lossless-max-gb N]`, `--until <UTC>` and `--min-free-gb N`.
fn capture_args(
    p: &mut Parsed,
    lossless: bool,
    source: &Source,
    record: bool,
) -> Result<crate::capture::CaptureArgs, UsageError> {
    use crate::capture::{CaptureArgs, DEFAULT_LOSSLESS_MAX_GB, LosslessArgs};
    let max_gb = p
        .take("--lossless-max-gb")
        .map(|v| number("--lossless-max-gb", &v, 1, 100_000))
        .transpose()?;
    let lossless = match (lossless, max_gb) {
        (true, gb) => {
            if record {
                return Err(UsageError(
                    "--lossless writes its own trace files: --record is not valid with it"
                        .to_owned(),
                ));
            }
            if !matches!(source, Source::Native | Source::Synthetic) {
                return Err(UsageError(
                    "--lossless needs --source native or synthetic".to_owned(),
                ));
            }
            Some(LosslessArgs::with_max_gb(
                gb.unwrap_or(DEFAULT_LOSSLESS_MAX_GB),
            ))
        }
        (false, Some(_)) => {
            return Err(UsageError(
                "--lossless-max-gb is valid only with --lossless".to_owned(),
            ));
        }
        (false, None) => None,
    };
    let until = p
        .take("--until")
        .map(|v| {
            format::parse_utc(&v).ok_or_else(|| {
                UsageError(format!(
                    "--until must be a UTC time like 2026-10-11T12:00:00Z, not {}",
                    quoted(&v)
                ))
            })
        })
        .transpose()?;
    let min_free_bytes = p
        .take("--min-free-gb")
        .map(|v| number("--min-free-gb", &v, 1, 100_000))
        .transpose()?
        .map(|gb| gb.saturating_mul(1_000_000_000));
    Ok(CaptureArgs {
        lossless,
        until,
        min_free_bytes,
    })
}

fn parse_client(args: &[String]) -> Result<Command, UsageError> {
    let mut p = split(args, &["--pipe", "--entity", "--minutes"])?;
    let pipe = p
        .take("--pipe")
        .ok_or_else(|| UsageError("--pipe <name> is required".to_owned()))
        .and_then(|n| pipe_name(&n))?;
    let mut positional = p.positional.clone().into_iter();
    let name = positional.next().ok_or_else(|| {
        UsageError(
            "a request is required: status, diagnostics, catalog, query or subscribe".to_owned(),
        )
    })?;
    let request = match name.as_str() {
        "status" => ClientRequest::Status,
        "diagnostics" => ClientRequest::Diagnostics,
        "catalog" => ClientRequest::Catalog,
        "query" => ClientRequest::Query {
            metric: positional
                .next()
                .ok_or_else(|| UsageError("query needs a metric name".to_owned()))?,
            entity: p.take("--entity"),
            minutes: match p.take("--minutes") {
                Some(v) => number("--minutes", &v, 1, 525_600)?,
                None => DEFAULT_MINUTES,
            },
        },
        "subscribe" => ClientRequest::Subscribe {
            frames: positional
                .next()
                .ok_or_else(|| UsageError("subscribe needs a frame count".to_owned()))
                .and_then(|v| number("subscribe", &v, 1, 1_000_000))?,
        },
        other => return Err(UsageError(format!("unknown request {}", quoted(other)))),
    };
    if let Some(extra) = positional.next() {
        return Err(UsageError(format!(
            "unexpected argument {}",
            quoted(&extra)
        )));
    }
    p.finish()?;
    Ok(Command::Client(ClientArgs { pipe, request }))
}

/// The arguments of `doctor` and `diagnostics`: `--data-dir <dir>` and nothing else.
fn parse_doctor(args: &[String]) -> Result<PathBuf, UsageError> {
    let mut p = split(args, &["--data-dir"])?;
    if let Some(extra) = p.positional.first() {
        return Err(UsageError(format!("unexpected argument {}", quoted(extra))));
    }
    let data_dir = p.data_dir()?;
    p.finish()?;
    Ok(data_dir)
}

fn parse_migrate(args: &[String]) -> Result<Command, UsageError> {
    let dry_run = args.iter().filter(|a| *a == "--dry-run").count();
    if dry_run > 1 {
        return Err(UsageError("\"--dry-run\" is given twice".to_owned()));
    }
    let rest: Vec<String> = args.iter().filter(|a| *a != "--dry-run").cloned().collect();
    let mut p = split(&rest, &["--data-dir"])?;
    if let Some(extra) = p.positional.first() {
        return Err(UsageError(format!("unexpected argument {}", quoted(extra))));
    }
    let data_dir = p.data_dir()?;
    p.finish()?;
    Ok(Command::Migrate {
        data_dir,
        dry_run: dry_run == 1,
    })
}

fn parse_query(args: &[String]) -> Result<Command, UsageError> {
    let mut p = split(
        args,
        &[
            "--data-dir",
            "--entity",
            "--minutes",
            "--end",
            "--by",
            "--per",
            "--a",
            "--b",
            "--around",
            "--days",
            "--workload",
            "--label",
        ],
    )?;
    let data_dir = p.data_dir()?;
    let mut positional = p.positional.clone().into_iter();
    let name = positional.next().ok_or_else(|| {
        UsageError(
            "a query is required: series, now, history, top, timeline, explain, stats, advice or compare"
                .to_owned(),
        )
    })?;
    let query = match name.as_str() {
        "series" => Query::Series,
        "now" => Query::Now,
        "stats" => Query::Stats,
        "advice" => Query::Advice { end: end(&mut p)? },
        "compare" => Query::Compare(parse_compare(&mut p)?),
        "history" => {
            let metric = positional
                .next()
                .ok_or_else(|| UsageError("history needs a metric name".to_owned()))?;
            let entity = p.take("--entity");
            let (minutes, end) = range(&mut p)?;
            Query::History(HistoryArgs {
                metric,
                entity,
                minutes,
                end,
            })
        }
        "top" => {
            let (minutes, end) = range(&mut p)?;
            let by = match p.take("--by").as_deref() {
                None | Some("cpu") => TopResource::Cpu,
                Some("memory") => TopResource::Memory,
                Some("io") => TopResource::Io,
                Some(other) => {
                    return Err(UsageError(format!(
                        "--by must be cpu, memory or io, not {}",
                        quoted(other)
                    )));
                }
            };
            Query::Top(TopArgs { minutes, by, end })
        }
        "timeline" => {
            let (minutes, end) = range(&mut p)?;
            let per = match p.take("--per").as_deref() {
                None => None,
                Some("second") => Some(crate::timeline::Per::Second),
                Some("minute") => Some(crate::timeline::Per::Minute),
                Some(other) => {
                    return Err(UsageError(format!(
                        "--per must be second or minute, not {}",
                        quoted(other)
                    )));
                }
            };
            Query::Timeline(TimelineArgs { minutes, per, end })
        }
        "explain" => {
            let at = positional.next().ok_or_else(|| {
                UsageError("explain needs a UTC time like 2026-10-04T12:00:00Z".to_owned())
            })?;
            Query::Explain(format::parse_utc(&at).ok_or_else(|| {
                UsageError(format!(
                    "explain needs a UTC time like 2026-10-04T12:00:00Z, not {}",
                    quoted(&at)
                ))
            })?)
        }
        other => {
            return Err(UsageError(format!("unknown query {}", quoted(other))));
        }
    };
    if let Some(extra) = positional.next() {
        return Err(UsageError(format!(
            "unexpected argument {}",
            quoted(&extra)
        )));
    }
    p.finish()?;
    Ok(Command::Query { data_dir, query })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn ok(text: &str) -> Command {
        parse(&args(text)).unwrap_or_else(|e| panic!("{text}: {}", e.0))
    }

    fn err(text: &str) -> String {
        match parse(&args(text)) {
            Err(e) => e.0,
            Ok(c) => panic!("{text}: parsed as {c:?}"),
        }
    }

    #[test]
    fn version_and_help() {
        assert_eq!(ok("--version"), Command::Version);
        assert_eq!(ok("-V"), Command::Version);
        assert_eq!(ok("--help"), Command::Help);
        assert_eq!(ok(""), Command::Help);
        assert!(err("--version extra").contains("unknown"));
    }

    /// `--service` stands alone: the SCM passes no other argument.
    #[test]
    fn service_takes_no_other_argument() {
        assert_eq!(ok("--service"), Command::Service);
        assert_eq!(
            ok(r"migrate --data-dir C:\d --dry-run"),
            Command::Migrate {
                data_dir: PathBuf::from(r"C:\d"),
                dry_run: true
            }
        );
        assert_eq!(
            ok(r"migrate --data-dir C:\d"),
            Command::Migrate {
                data_dir: PathBuf::from(r"C:\d"),
                dry_run: false
            }
        );
        assert!(err(r"migrate --data-dir C:\d --dry-run --dry-run").contains("twice"));
        assert!(err("migrate").contains("--data-dir"));
        assert!(err("--service extra").contains("unknown command or option"));
        assert!(err(r"--service --console --data-dir C:\d").contains("unknown option"));
    }

    #[test]
    fn console_with_defaults_and_options_in_any_order() {
        assert_eq!(
            ok("--console --data-dir C:\\d"),
            Command::Console(ConsoleArgs {
                data_dir: PathBuf::from("C:\\d"),
                pipe: None,
                broker_pipe: None,
                source: Source::Native,
                interval_s: DEFAULT_INTERVAL_S,
                duration_s: None,
                record: None,
                capture: crate::capture::CaptureArgs::default(),
                frame_target: None,
            })
        );
        assert_eq!(
            ok("--interval-s 2 --data-dir C:\\d --console --duration-s 30 --source none"),
            Command::Console(ConsoleArgs {
                data_dir: PathBuf::from("C:\\d"),
                pipe: None,
                broker_pipe: None,
                source: Source::None,
                interval_s: 2,
                duration_s: Some(30),
                record: None,
                capture: crate::capture::CaptureArgs::default(),
                frame_target: None,
            })
        );
    }

    #[test]
    fn console_with_a_frame_target() {
        let target = |text: &str| match ok(text) {
            Command::Console(args) => args.frame_target,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            target(r"--console --data-dir C:\d --frame-target 4242"),
            Some(4242)
        );
        assert_eq!(target(r"--console --data-dir C:\d"), None);
        assert!(err(r"--console --data-dir C:\d --frame-target 0").contains("1 to"));
        assert!(err(r"--console --data-dir C:\d --frame-target 4294967296").contains("1 to"));
        assert!(err(r"--console --data-dir C:\d --frame-target x").contains("whole number"));
        assert!(
            err(r"--console --data-dir C:\d --frame-target 4 --source none")
                .contains("only with --source native")
        );
    }

    #[test]
    fn console_with_a_recording() {
        let record = |text: &str| match ok(text) {
            Command::Console(args) => args.record,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            record(r"--console --data-dir C:\d --record C:\c\run.ptrace"),
            Some(RecordArgs {
                path: PathBuf::from(r"C:\c\run.ptrace"),
                max_bytes: 1_000_000_000,
                rotate: false,
            })
        );
        assert_eq!(
            record(r"--console --data-dir C:\d --record-max-mb 5 --record C:\c\run.ptrace"),
            Some(RecordArgs {
                path: PathBuf::from(r"C:\c\run.ptrace"),
                max_bytes: 5_000_000,
                rotate: false,
            })
        );
        assert!(err(r"--console --data-dir C:\d --record-max-mb 5").contains("only with --record"));
        assert!(
            err(r"--console --data-dir C:\d --record r.ptrace --record-max-mb 0")
                .contains("1 to 1000000")
        );
    }

    #[test]
    fn console_errors_are_usage_errors() {
        assert!(err("--console").contains("--data-dir"));
        assert!(err("--console --data-dir").contains("needs a value"));
        assert!(err("--console --data-dir C:\\d --interval-s 0").contains("1 to 3600"));
        assert!(err("--console --data-dir C:\\d --interval-s x").contains("whole number"));
        assert!(err("--console --data-dir C:\\d --data-dir C:\\e").contains("twice"));
        assert!(err("--console --data-dir C:\\d --pipe p").contains("perfy-test-<uuid>"));
        assert!(err("--console --data-dir C:\\d --pipe Perfy.Ui.v1").contains("reserved"));
        assert!(err("--console --data-dir C:\\d --pipe perfy.ui.v1").contains("reserved"));
        assert!(err("--console --data-dir C:\\d extra").contains("unexpected"));
        assert!(err("--console --data-dir C:\\d --entity x").contains("unknown option"));
        assert!(
            err("--console --data-dir C:\\d --source replay")
                .contains("native, synthetic, none or replay:<trace>")
        );
        assert!(err("--console --data-dir C:\\d --source replay:").contains("path of a trace"));
        assert!(
            err("--console --data-dir C:\\d --replay-speed max")
                .contains("only with --source replay")
        );
        assert!(
            err("--console --data-dir C:\\d --source replay:t.ptrace --replay-speed 2x")
                .contains("recorded or max")
        );
    }

    #[test]
    fn console_with_the_capture_options() {
        use crate::capture::{CaptureArgs, LosslessArgs};
        let capture = |text: &str| match ok(text) {
            Command::Console(args) => args.capture,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            capture(r"--console --data-dir C:\d"),
            CaptureArgs::default()
        );
        assert_eq!(
            capture(
                r"--console --lossless --data-dir C:\d --until 2026-10-11T18:00:00Z --min-free-gb 30"
            ),
            CaptureArgs {
                lossless: Some(LosslessArgs {
                    max_total_bytes: 20_000_000_000,
                    file_bytes: 256_000_000,
                }),
                until: format::parse_utc("2026-10-11T18:00:00Z"),
                min_free_bytes: Some(30_000_000_000),
            }
        );
        assert_eq!(
            capture(r"--console --data-dir C:\d --lossless-max-gb 8 --lossless --source synthetic")
                .lossless
                .map(|l| l.max_total_bytes),
            Some(8_000_000_000)
        );
    }

    #[test]
    fn capture_option_errors_are_usage_errors() {
        for (text, expected) in [
            (r"--console --data-dir C:\d --lossless --lossless", "twice"),
            (
                r"--console --data-dir C:\d --lossless-max-gb 5",
                "only with --lossless",
            ),
            (
                r"--console --data-dir C:\d --lossless --lossless-max-gb 0",
                "1 to 100000",
            ),
            (
                r"--console --data-dir C:\d --lossless --record C:\r.ptrace",
                "--record is not valid",
            ),
            (
                r"--console --data-dir C:\d --lossless --source none",
                "native or synthetic",
            ),
            (
                r"--console --data-dir C:\d --lossless --source replay:C:\t.ptrace",
                "native or synthetic",
            ),
            (r"--console --data-dir C:\d --until tomorrow", "UTC time"),
            (r"--console --data-dir C:\d --min-free-gb 0", "1 to 100000"),
            (r"query --data-dir C:\d now --lossless", "unknown option"),
        ] {
            assert!(err(text).contains(expected), "{text}: {}", err(text));
        }
    }

    #[test]
    fn console_with_a_replay_source() {
        let replay = |speed| {
            Source::Replay(ReplayArgs {
                trace: PathBuf::from(r"C:\t\a.ptrace"),
                speed,
            })
        };
        let source = |text: &str| match ok(text) {
            Command::Console(args) => args.source,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            source(r"--console --data-dir C:\d --source replay:C:\t\a.ptrace"),
            replay(ReplaySpeed::Recorded)
        );
        assert_eq!(
            source(r"--console --replay-speed max --data-dir C:\d --source replay:C:\t\a.ptrace"),
            replay(ReplaySpeed::Max)
        );
        assert_eq!(
            source(
                r"--console --data-dir C:\d --source replay:C:\t\a.ptrace --replay-speed recorded"
            ),
            replay(ReplaySpeed::Recorded)
        );
    }

    #[test]
    fn console_with_a_pipe_and_the_synthetic_source() {
        let name = "perfy-test-01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(
            ok(&format!(
                "--console --data-dir C:\\d --pipe {name} --source synthetic"
            )),
            Command::Console(ConsoleArgs {
                data_dir: PathBuf::from("C:\\d"),
                pipe: Some(name.to_owned()),
                broker_pipe: None,
                source: Source::Synthetic,
                interval_s: DEFAULT_INTERVAL_S,
                duration_s: None,
                record: None,
                capture: crate::capture::CaptureArgs::default(),
                frame_target: None,
            })
        );
    }

    #[test]
    fn queries() {
        let dir = PathBuf::from("C:\\d");
        for (text, query) in [
            ("query --data-dir C:\\d series", Query::Series),
            ("query now --data-dir C:\\d", Query::Now),
            ("query --data-dir C:\\d stats", Query::Stats),
            ("query advice --data-dir C:\\d", Query::Advice { end: None }),
        ] {
            assert_eq!(
                ok(text),
                Command::Query {
                    data_dir: dir.clone(),
                    query
                }
            );
        }
        assert_eq!(
            ok("query --data-dir C:\\d history cpu.busy"),
            Command::Query {
                data_dir: dir.clone(),
                query: Query::History(HistoryArgs {
                    metric: "cpu.busy".to_owned(),
                    entity: None,
                    minutes: DEFAULT_MINUTES,
                    end: None,
                })
            }
        );
        assert_eq!(
            ok(
                "query history cpu.busy --entity cpu/pkg0 --minutes 60 --end 2026-10-04T12:00:00Z --data-dir C:\\d"
            ),
            Command::Query {
                data_dir: dir,
                query: Query::History(HistoryArgs {
                    metric: "cpu.busy".to_owned(),
                    entity: Some("cpu/pkg0".to_owned()),
                    minutes: 60,
                    end: format::parse_utc("2026-10-04T12:00:00Z"),
                })
            }
        );
    }

    #[test]
    fn timeline_and_explain_queries() {
        let dir = PathBuf::from("C:\\d");
        assert_eq!(
            ok("query --data-dir C:\\d timeline"),
            Command::Query {
                data_dir: dir.clone(),
                query: Query::Timeline(TimelineArgs {
                    minutes: DEFAULT_MINUTES,
                    per: None,
                    end: None,
                })
            }
        );
        assert_eq!(
            ok(
                "query timeline --minutes 120 --per second --end 2026-10-04T12:00:00Z --data-dir C:\\d"
            ),
            Command::Query {
                data_dir: dir.clone(),
                query: Query::Timeline(TimelineArgs {
                    minutes: 120,
                    per: Some(crate::timeline::Per::Second),
                    end: format::parse_utc("2026-10-04T12:00:00Z"),
                })
            }
        );
        assert_eq!(
            ok("query --data-dir C:\\d explain 2026-10-04T12:00:05Z"),
            Command::Query {
                data_dir: dir,
                query: Query::Explain(format::parse_utc("2026-10-04T12:00:05Z").expect("time")),
            }
        );
        assert!(err("query --data-dir C:\\d timeline --per hour").contains("second or minute"));
        assert!(err("query --data-dir C:\\d explain").contains("UTC time"));
        assert!(err("query --data-dir C:\\d explain noon").contains("UTC time"));
        assert!(err("query --data-dir C:\\d history m --per second").contains("not valid here"));
    }

    #[test]
    fn query_errors_are_usage_errors() {
        assert!(err("query series").contains("--data-dir"));
        assert!(err("query --data-dir C:\\d").contains("a query is required"));
        assert!(err("query --data-dir C:\\d tables").contains("unknown query"));
        assert!(err("query --data-dir C:\\d history").contains("metric"));
        assert!(err("query --data-dir C:\\d now extra").contains("unexpected"));
        assert!(err("query --data-dir C:\\d now --entity x").contains("not valid here"));
        assert!(err("query --data-dir C:\\d history m --minutes 0").contains("1 to 525600"));
        assert!(err("query --data-dir C:\\d history m --end yesterday").contains("UTC time"));
        assert!(err("query --data-dir C:\\d --console").contains("unknown option"));
        assert!(err("query --data-dir C:\\d top --by disk").contains("cpu, memory or io"));
        assert!(err("query --data-dir C:\\d top --entity x").contains("not valid here"));
        assert!(err("query --data-dir C:\\d history m --by cpu").contains("not valid here"));
        assert!(err("query --data-dir C:\\d top extra").contains("unexpected"));
    }

    #[test]
    fn advice_takes_an_optional_end_only() {
        assert_eq!(
            ok("query --data-dir C:\\d advice --end 2026-10-04T12:00:00Z"),
            Command::Query {
                data_dir: PathBuf::from("C:\\d"),
                query: Query::Advice {
                    end: format::parse_utc("2026-10-04T12:00:00Z")
                },
            }
        );
        assert!(err("query --data-dir C:\\d advice --minutes 5").contains("not valid here"));
        assert!(err("query --data-dir C:\\d advice --end soon").contains("UTC time"));
    }

    #[test]
    fn compare_takes_two_windows_or_a_time_with_days_and_one_filter() {
        let t = |s: &str| format::parse_utc(s).expect("UTC");
        assert_eq!(
            ok(
                "query --data-dir C:\\d compare --a 2026-10-01T00:00:00Z/2026-10-02T00:00:00Z \
                --b 2026-10-03T00:00:00Z/2026-10-04T00:00:00Z --workload build"
            ),
            Command::Query {
                data_dir: PathBuf::from("C:\\d"),
                query: Query::Compare(CompareArgs {
                    windows: CompareWindows::Explicit {
                        a: (t("2026-10-01T00:00:00Z"), t("2026-10-02T00:00:00Z")),
                        b: (t("2026-10-03T00:00:00Z"), t("2026-10-04T00:00:00Z")),
                    },
                    workload: Some(perfy_analyze::workload::Workload::Build),
                    label: None,
                }),
            }
        );
        assert_eq!(
            ok("query --data-dir C:\\d compare --around 2026-10-04T12:00:00Z --label build"),
            Command::Query {
                data_dir: PathBuf::from("C:\\d"),
                query: Query::Compare(CompareArgs {
                    windows: CompareWindows::Around {
                        at: t("2026-10-04T12:00:00Z"),
                        days: DEFAULT_COMPARE_DAYS,
                    },
                    workload: None,
                    label: Some("build".to_owned()),
                }),
            }
        );
        assert!(err("query --data-dir C:\\d compare").contains("--a and --b, or --around"));
        assert!(
            err(
                "query --data-dir C:\\d compare --a 2026-10-02T00:00:00Z/2026-10-01T00:00:00Z --b \
                 2026-10-03T00:00:00Z/2026-10-04T00:00:00Z"
            )
            .contains("end after")
        );
        assert!(
            err("query --data-dir C:\\d compare --around 2026-10-04T12:00:00Z --days 0")
                .contains("--days")
        );
        assert!(err("query --data-dir C:\\d compare --around 2026-10-04T12:00:00Z --workload game --label x")
            .contains("cannot be combined"));
        assert!(
            err("query --data-dir C:\\d compare --around 2026-10-04T12:00:00Z --workload chess")
                .contains("GAME")
        );
        assert!(
            err("query --data-dir C:\\d advice --around 2026-10-04T12:00:00Z")
                .contains("not valid here")
        );
    }

    #[test]
    fn doctor_takes_the_data_directory_only() {
        assert_eq!(
            ok(r"doctor --data-dir C:\d"),
            Command::Doctor {
                data_dir: PathBuf::from(r"C:\d")
            }
        );
        assert!(err("doctor").contains("--data-dir"));
        assert!(err(r"doctor --data-dir C:\d now").contains("unexpected"));
        assert!(err(r"doctor --data-dir C:\d --minutes 5").contains("unknown option"));
    }

    #[test]
    fn diagnostics_takes_the_data_directory_only() {
        assert_eq!(
            ok(r"diagnostics --data-dir C:\d"),
            Command::Diagnostics {
                data_dir: PathBuf::from(r"C:\d")
            }
        );
        assert!(err("diagnostics").contains("--data-dir"));
        assert!(err(r"diagnostics --data-dir C:\d pages").contains("unexpected"));
        assert!(err(r"diagnostics --data-dir C:\d --pipe x").contains("unknown option"));
    }

    #[test]
    fn top_queries() {
        let dir = PathBuf::from("C:\\d");
        assert_eq!(
            ok("query --data-dir C:\\d top"),
            Command::Query {
                data_dir: dir.clone(),
                query: Query::Top(TopArgs {
                    minutes: DEFAULT_MINUTES,
                    by: TopResource::Cpu,
                    end: None,
                })
            }
        );
        assert_eq!(
            ok("query top --by io --minutes 60 --end 2026-10-04T12:00:00Z --data-dir C:\\d"),
            Command::Query {
                data_dir: dir,
                query: Query::Top(TopArgs {
                    minutes: 60,
                    by: TopResource::Io,
                    end: format::parse_utc("2026-10-04T12:00:00Z"),
                })
            }
        );
        assert!(matches!(
            ok("query --data-dir C:\\d top --by memory"),
            Command::Query {
                query: Query::Top(TopArgs {
                    by: TopResource::Memory,
                    ..
                }),
                ..
            }
        ));
    }

    #[test]
    fn client_requests() {
        let pipe = "perfy-test-01234567-89ab-cdef-0123-456789abcdef";
        let client = |request| {
            Command::Client(ClientArgs {
                pipe: pipe.to_owned(),
                request,
            })
        };
        assert_eq!(
            ok(&format!("client --pipe {pipe} status")),
            client(ClientRequest::Status)
        );
        assert_eq!(
            ok(&format!("client catalog --pipe {pipe}")),
            client(ClientRequest::Catalog)
        );
        assert_eq!(
            ok(&format!("client --pipe {pipe} diagnostics")),
            client(ClientRequest::Diagnostics)
        );
        assert_eq!(
            ok(&format!("client --pipe {pipe} subscribe 3")),
            client(ClientRequest::Subscribe { frames: 3 })
        );
        assert_eq!(
            ok(&format!(
                "client --pipe {pipe} query cpu.busy --entity cpu/pkg0 --minutes 5"
            )),
            client(ClientRequest::Query {
                metric: "cpu.busy".to_owned(),
                entity: Some("cpu/pkg0".to_owned()),
                minutes: 5,
            })
        );
        assert!(err("client status").contains("--pipe"));
        assert!(err("client --pipe Perfy.Ui.v1 status").contains("reserved"));
        assert!(err(&format!("client --pipe {pipe}")).contains("a request is required"));
        assert!(err(&format!("client --pipe {pipe} subscribe 0")).contains("1 to 1000000"));
        assert!(err(&format!("client --pipe {pipe} status --entity x")).contains("not valid here"));
        assert!(err(&format!("client --pipe {pipe} export")).contains("unknown request"));
    }

    #[test]
    fn unknown_arguments_are_escaped() {
        assert!(err("bogus").contains("\"bogus\""));
        let e = parse(&["x\u{1b}[31m".to_owned()]).expect_err("usage error");
        assert!(!e.0.contains('\u{1b}'), "control characters are escaped");
    }
}
