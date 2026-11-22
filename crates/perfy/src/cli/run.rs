//! `perfy run [--workload render] --label <label> [--pipe <name>] -- <command> [<argument>...]` (advisor.md §7): a
//! start mark, the command, then a stop mark carrying its wall time, exit code and the CPU time of its process tree,
//! for repeatable build, render and LLM benchmarks (Compare filters on the label).
//!
//! - The CPU time comes from a job object that `perfy` enters before it starts the command
//!   (`perfy_win::accounting`): every process of the tree is counted, also those that exit early. `perfy`'s
//!   own CPU time is subtracted. Without a job (the call failed) the stop mark carries no CPU time.
//! - Ctrl+C reaches the command; `perfy` ignores the first one so that it can still send the stop mark (a
//!   second one ends it).
//! - The command runs even when the collector cannot be reached (the marks are then missing, which is said on
//!   standard error); `perfy run` exits with the command's exit code, or 1 if it could not start.
//! - Each mark uses its own connection: a long command outlives the pipe's 10-minute idle limit.
//! - Both marks carry the root of the command's process tree (DEC-99 item 4): `perfy` itself (PID and
//!   CreateTime), whose descendants are the command's processes, so the collector can tag the tree BUILD. A
//!   collector that does not know marks with a root (M7b) refuses them; the mark is then sent again without it.
//! - `--workload render` (DEC-172) makes the start mark name RENDER for the tree instead (a mark of code 5); the
//!   option takes no other value, and without it the tree is BUILD. The retry without a root drops it too.
//! - The command is the user's program, measured as it runs without Perfy: it gets the error mode it would get from
//!   the shell that started `perfy run`, not the one `perfy` set for itself (item 414,
//!   `perfy_win::errormode::user_program_flags`): Windows' default when `perfy` was started with it (from cmd), so
//!   its own error dialogs (a missing DLL, a drive that is not ready) show as they would; `perfy`'s own mode, which
//!   keeps the shell's bits, when the shell had turned the dialogs off itself (Git Bash and PowerShell do), so a run
//!   does not stop on a dialog where it would not without Perfy.

use super::{endpoint, request, usage};
use perfy_wire::ui::{
    Mark, MarkAction, MarkLabel, Reply, Request, RunResult, RunRoot, RunWorkload,
};
use std::os::windows::process::CommandExt;
use std::process::ExitCode;
use std::time::Instant;

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub label: MarkLabel,
    pub pipe: Option<String>,
    /// `--workload render`; `None`: BUILD.
    pub workload: Option<RunWorkload>,
    pub command: String,
    pub arguments: Vec<String>,
}

/// Parses `[--workload render] --label <label> [--pipe <name>] -- <command> [<argument>...]` (the options in any
/// order, each once).
pub fn parse(args: &[String]) -> Result<RunArgs, String> {
    let mut label = None;
    let mut pipe = None;
    let mut workload = None;
    let mut it = args.iter();
    loop {
        match it.next().map(String::as_str) {
            Some("--label") if label.is_none() => {
                let l = it.next().ok_or("--label needs a label")?;
                label = Some(MarkLabel::new(l).map_err(|e| e.to_string())?);
            }
            Some("--pipe") if pipe.is_none() => {
                pipe = Some(it.next().ok_or("--pipe needs a pipe name")?.clone());
            }
            Some("--workload") if workload.is_none() => {
                workload = match it.next().map(String::as_str) {
                    Some("render") => Some(RunWorkload::Render),
                    Some(other) => {
                        return Err(format!(
                            "unknown workload {:?} (--workload takes render; without it the run is a build)",
                            perfy_model::sanitize::text(other, 64)
                        ));
                    }
                    None => return Err("--workload needs a workload (render)".to_owned()),
                };
            }
            Some("--") => break,
            Some(other) => {
                return Err(format!(
                    "unexpected argument {other:?} (the command follows --)"
                ));
            }
            None => return Err("the command follows --".to_owned()),
        }
    }
    let command = it.next().ok_or("a command is required after --")?.clone();
    Ok(RunArgs {
        label: label.ok_or("--label is required")?,
        pipe,
        workload,
        command,
        arguments: it.cloned().collect(),
    })
}

fn send_once(endpoint: &crate::ui::source::pipe::Endpoint, mark: Mark) -> Result<(), String> {
    match request(endpoint, Request::Mark(mark))? {
        Reply::Ack => Ok(()),
        _ => Err("unexpected reply".to_owned()),
    }
}

/// Sends a mark; a mark with a root that fails is sent again without the root and the workload (a collector of M7b),
/// which is said on standard error.
fn send(endpoint: &crate::ui::source::pipe::Endpoint, mark: Mark) -> Result<(), String> {
    let retry = mark.root.is_some().then(|| Mark {
        root: None,
        workload: None,
        ..mark.clone()
    });
    match (send_once(endpoint, mark), retry) {
        (Err(e), Some(plain)) => {
            let sent = send_once(endpoint, plain);
            if sent.is_ok() {
                eprintln!(
                    "perfy run: the mark was stored without the process tree ({e}), so the tree is not tagged"
                );
            }
            sent
        }
        (result, _) => result,
    }
}

/// This process as the root of the command's tree, when its creation time can be read.
fn own_root() -> Option<RunRoot> {
    let create_time = perfy_win::selfproc::creation_time(perfy_win::selfproc::current())
        .map_err(|e| eprintln!("perfy run: the process tree cannot be tagged: {e}"))
        .ok()?;
    Some(RunRoot {
        pid: std::process::id(),
        create_time,
    })
}

fn seconds(us: u64) -> String {
    format!("{:.1} s", us as f64 / 1e6)
}

pub fn main(args: &[String]) -> ExitCode {
    let args = match parse(args) {
        Ok(a) => a,
        Err(e) => return usage("run", &e),
    };
    let endpoint = match endpoint(args.pipe.as_deref()) {
        Ok(e) => e,
        Err(e) => return usage("run", &e),
    };
    let label = args.label.as_str().to_owned();
    let root = own_root();
    let started = send(
        &endpoint,
        Mark {
            action: MarkAction::Start,
            label: args.label.clone(),
            run: None,
            root,
            // A workload belongs to a start mark with a root (`Mark`): without a root the run is not tagged.
            workload: root.and(args.workload),
        },
    );
    if let Err(e) = &started {
        eprintln!("perfy run: the start mark was not stored: {e}");
    }
    let job = perfy_win::accounting::AccountingJob::enter()
        .map_err(|e| eprintln!("perfy run: no process-tree CPU time: {e}"))
        .ok();
    if let Err(e) = perfy_win::console::install_stop_handler() {
        eprintln!("perfy run: Ctrl+C would also end perfy: {e}");
    }
    let t0 = Instant::now();
    let status = std::process::Command::new(&args.command)
        .args(&args.arguments)
        .creation_flags(perfy_win::errormode::user_program_flags())
        .status();
    let wall_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
    let status = match status {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "perfy run: cannot start {}: {e}",
                perfy_model::sanitize::text(&args.command, 260)
            );
            return ExitCode::FAILURE;
        }
    };
    // Exit codes are 32-bit on Windows; std gives them as i32.
    let exit_code = status
        .code()
        .map_or(1, |c| u32::from_ne_bytes(c.to_ne_bytes()));
    let own = perfy_win::sched::process_cpu_time_us().unwrap_or(0);
    let cpu_us = job
        .as_ref()
        .and_then(|j| j.cpu_time_us().ok())
        .map(|t| t.saturating_sub(own));
    let stopped = send(
        &endpoint,
        Mark {
            action: MarkAction::Stop,
            label: args.label,
            run: Some(RunResult {
                wall_us,
                exit_code,
                cpu_us,
            }),
            root,
            workload: None,
        },
    );
    let marks = match (&started, &stopped) {
        (Ok(()), Ok(())) => "marks stored".to_owned(),
        (_, Err(e)) => format!("the stop mark was not stored: {e}"),
        (Err(_), Ok(())) => "only the stop mark was stored".to_owned(),
    };
    eprintln!(
        "perfy run: {label}: wall {}, CPU {} (process tree), exit code {exit_code}; {marks}",
        seconds(wall_us),
        cpu_us.map_or_else(|| "not measured".to_owned(), seconds),
    );
    std::process::exit(i32::from_ne_bytes(exit_code.to_ne_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_command_follows_the_double_dash_with_its_own_arguments() {
        let a = parse(&args(
            "--label build --pipe perfy-test-x -- cargo build --release -j 32",
        ))
        .expect("valid");
        assert_eq!(a.label.as_str(), "build");
        assert_eq!(a.pipe.as_deref(), Some("perfy-test-x"));
        assert_eq!(a.command, "cargo");
        assert_eq!(a.arguments, ["build", "--release", "-j", "32"]);
        let a = parse(&args("--label x -- --label")).expect("an argument of the command");
        assert_eq!(a.command, "--label");
        for bad in [
            "",
            "--label x",
            "--label x --",
            "-- cmd",
            "--label a;b -- cmd",
            "cmd --label x",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
    /// DEC-172 (Q4): `--workload render` names RENDER, before or after the label; without it the run is a build,
    /// and any other value, a missing value or a second `--workload` is refused.
    #[test]
    fn the_workload_option_takes_render_only() {
        let a = parse(&args(
            "--workload render --label clip -- ffmpeg -i in.mkv out.mp4",
        ))
        .expect("valid");
        assert_eq!(a.workload, Some(RunWorkload::Render));
        assert_eq!(a.command, "ffmpeg");
        let a = parse(&args(
            "--label clip --workload render -- blender -b scene.blend",
        ))
        .expect("valid");
        assert_eq!(a.workload, Some(RunWorkload::Render));
        assert_eq!(
            parse(&args("--label b -- cargo build"))
                .expect("valid")
                .workload,
            None
        );
        let a =
            parse(&args("--label b -- tool --workload game")).expect("an argument of the command");
        assert_eq!((a.workload, a.arguments.len()), (None, 2));
        for bad in [
            "--workload build --label b -- cargo build",
            "--workload game --label b -- x",
            "--workload Render --label b -- x",
            "--label b --workload",
            "--workload render --workload render --label b -- x",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
