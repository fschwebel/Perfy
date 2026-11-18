//! The concurrent runner of `cargo xtask check` (#213 GATE-SPEED): the gate's steps run in lanes, the steps of one
//! lane one after the other and the lanes at the same time. Each step runs in its own process (`cargo xtask check
//! --step <name>`) whose standard output and error go into one pipe, so its whole output, in the order it was
//! written, is printed as one labelled block when the step ends: the outputs of steps that run at the same time
//! never interleave.
//!
//! Item 333 (GATE-STEP-TIMEOUT): every external process of the gate has a time limit. A step that runs past its
//! limit has its whole process tree killed and fails with "timed out after N s" in its block, so the gate ends
//! and releases its locks instead of waiting for a hung process (a PSScriptAnalyzer process that crashed and then
//! waited at 0 % CPU for 47 minutes held every other gate on the PC). The limits are in
//! [`crate::check::STEP_LIMITS`].

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long the output of a step that has ended is still read: a process the step started and left running keeps
/// the pipe open, and the gate must not wait for it.
const DRAIN: Duration = Duration::from_secs(10);

/// How often a running process is looked at while its limit is waited for.
const POLL: Duration = Duration::from_millis(50);

/// How long `taskkill`, and then the killed process, are waited for.
const KILL_WAIT: Duration = Duration::from_secs(15);

/// A finished step: its name, whether it passed, how long it took and its whole output (standard output and error
/// in the order they were written).
#[derive(Debug)]
pub struct Finished {
    pub name: String,
    pub passed: bool,
    /// The step ran past its limit and its process tree was killed (`passed` is then false).
    pub timed_out: bool,
    pub secs: f64,
    pub output: Vec<u8>,
}

/// `%SystemRoot%\System32\taskkill.exe`, by absolute path (a bare name would be looked up in the current folder
/// and on the `PATH`).
fn taskkill_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .filter(|r| !r.is_empty())
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join("taskkill.exe")
}

/// Waits for `child` to end for at most `limit`. `None` when the limit passed: the child has then been killed
/// with everything it started ([`kill_tree`]).
pub fn wait_within(child: &mut Child, limit: Duration) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            kill_tree(child);
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

/// Ends `child` and every process it started, then reaps it; each wait is bounded by [`KILL_WAIT`].
///
/// std offers no process tree: a Job Object needs FFI, and xtask is std-only. The tool is `taskkill /T /F /PID
/// <pid>` from System32: `/T` ends the processes whose chain of parent ids leads to the child, `/F` forces it. A
/// process whose parent already ended is not reachable that way, which is why the child, the root of the tree, is
/// still alive when `taskkill` runs. `Child::kill` follows for the direct child when `taskkill` could not run.
pub fn kill_tree(child: &mut Child) {
    let mut tool = Command::new(taskkill_path());
    tool.args(["/T", "/F", "/PID"])
        .arg(child.id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(mut running) = tool.spawn() {
        let deadline = Instant::now() + KILL_WAIT;
        while matches!(running.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                let _ = running.kill();
                break;
            }
            std::thread::sleep(POLL);
        }
        let _ = running.wait();
    }
    let _ = child.kill();
    let deadline = Instant::now() + KILL_WAIT;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(POLL);
    }
}

/// Reads `reader` to its end into `sink` on a detached thread; the receiver gets one message when it ended. If a
/// process the step started keeps the pipe open, the thread outlives the step ([`DRAIN`]).
fn read_into(
    mut reader: impl Read + Send + 'static,
    sink: Arc<Mutex<Vec<u8>>>,
) -> mpsc::Receiver<()> {
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut b) = sink.lock() {
                        b.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
        let _ = done_tx.send(());
    });
    done_rx
}

fn timed_out_error(limit: Duration) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!(
            "timed out after {} s; its process tree was killed",
            limit.as_secs()
        ),
    )
}

/// `Command::output` with a time limit: standard input is closed, both outputs are captured, and a process that
/// runs past `limit` is killed with its tree and reported as a [`std::io::ErrorKind::TimedOut`] error.
pub fn output_within(command: &mut Command, limit: Duration) -> std::io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    collect_within(command.spawn()?, limit)
}

/// How long a `git` process of the gate may run (item 333): the commands of the gate's own process, outside the
/// steps, which have their own limits.
pub const SHORT_LIMIT: Duration = Duration::from_secs(120);

/// How long a tool a gate step runs (`cargo metadata`, `cargo tree`, a PowerShell query, a test binary's list)
/// may take: it is seconds in practice. The step's own limit still bounds the step as a whole.
pub const TOOL_LIMIT: Duration = Duration::from_secs(300);

/// [`output_within`] for a child already started with piped output (and a standard input of the caller's choice).
pub fn collect_within(mut child: Child, limit: Duration) -> std::io::Result<Output> {
    let out = Arc::new(Mutex::new(Vec::new()));
    let err = Arc::new(Mutex::new(Vec::new()));
    let done = [
        child.stdout.take().map(|r| read_into(r, Arc::clone(&out))),
        child.stderr.take().map(|r| read_into(r, Arc::clone(&err))),
    ];
    let status = wait_within(&mut child, limit)?;
    for rx in done.into_iter().flatten() {
        let _ = rx.recv_timeout(DRAIN);
    }
    let Some(status) = status else {
        return Err(timed_out_error(limit));
    };
    let take = |buffer: &Arc<Mutex<Vec<u8>>>| buffer.lock().map(|b| b.clone()).unwrap_or_default();
    Ok(Output {
        status,
        stdout: take(&out),
        stderr: take(&err),
    })
}

/// `Command::status` with a time limit: the standard streams are inherited; a process that runs past `limit` is
/// killed with its tree and reported as a [`std::io::ErrorKind::TimedOut`] error.
pub fn status_within(command: &mut Command, limit: Duration) -> std::io::Result<ExitStatus> {
    let mut child = command.spawn()?;
    wait_within(&mut child, limit)?.ok_or_else(|| timed_out_error(limit))
}

/// Runs `command` with its standard output and error into one pipe, and waits for it at most `limit`: past it the
/// step's process tree is killed and the step fails, its block saying so. A command that cannot be started is a
/// failed step whose output says why.
pub fn run_captured(name: &str, mut command: Command, limit: Duration) -> Finished {
    let start = Instant::now();
    let (passed, timed_out, mut output) = match captured(&mut command, limit) {
        Ok(r) => r,
        Err(e) => (
            false,
            false,
            format!("cannot run the step: {e}\n").into_bytes(),
        ),
    };
    if timed_out {
        if !output.is_empty() && !output.ends_with(b"\n") {
            output.push(b'\n');
        }
        output.extend_from_slice(
            format!(
                "check: {name} timed out after {} s; its process tree was killed\n",
                limit.as_secs()
            )
            .as_bytes(),
        );
    }
    Finished {
        name: name.to_owned(),
        passed,
        timed_out,
        secs: start.elapsed().as_secs_f64(),
        output,
    }
}

/// `(passed, timed out, output)`.
fn captured(command: &mut Command, limit: Duration) -> std::io::Result<(bool, bool, Vec<u8>)> {
    let (reader, writer) = std::io::pipe()?;
    command.stdout(writer.try_clone()?).stderr(writer);
    let mut child = command.spawn()?;
    // The command holds the parent's copies of the write end: replace them, or the pipe never reports its end.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let done_rx = read_into(reader, Arc::clone(&buffer));
    let status = wait_within(&mut child, limit)?;
    let drained = done_rx.recv_timeout(DRAIN).is_ok();
    let mut output = buffer.lock().map(|b| b.clone()).unwrap_or_default();
    if !drained {
        output.extend_from_slice(
            format!(
                "\n(a process the step started still held its output open {} s after the step ended; the rest of \
                 its output is not shown)\n",
                DRAIN.as_secs()
            )
            .as_bytes(),
        );
    }
    Ok((
        status.is_some_and(|s| s.success()),
        status.is_none(),
        output,
    ))
}

/// Writes the block of a finished step: a header, its output, and its result line.
pub fn print_block(out: &mut dyn Write, f: &Finished) {
    let _ = writeln!(out, "check: ---- {} ----", f.name);
    if !f.output.is_empty() {
        let _ = out.write_all(&f.output);
        if !f.output.ends_with(b"\n") {
            let _ = writeln!(out);
        }
    }
    if f.passed {
        let _ = writeln!(out, "check: {} ok ({:.1} s)", f.name, f.secs);
    } else {
        let _ = writeln!(out, "check: {} FAILED ({:.1} s)", f.name, f.secs);
    }
    let _ = out.flush();
}

/// Runs the lanes at the same time, the steps of each lane in order, with `command_for(step)` as each step's
/// process and `limit_for(step)` as its time limit; writes each step's block to `out` as the step ends. Returns
/// the finished steps in the order of `lanes` (lane by lane), whatever order they ended in.
pub fn run_lanes<F, L>(
    lanes: &[&[&str]],
    command_for: F,
    limit_for: L,
    out: &mut dyn Write,
) -> Vec<Finished>
where
    F: Fn(&str) -> Command + Sync,
    L: Fn(&str) -> Duration + Sync,
{
    let order: Vec<&str> = lanes.iter().flat_map(|l| l.iter().copied()).collect();
    let mut finished: Vec<Finished> = Vec::new();
    let (tx, rx) = mpsc::channel::<Finished>();
    std::thread::scope(|s| {
        for lane in lanes {
            let tx = tx.clone();
            let (command_for, limit_for) = (&command_for, &limit_for);
            s.spawn(move || {
                for name in lane.iter() {
                    let finished = run_captured(name, command_for(name), limit_for(name));
                    if tx.send(finished).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        for f in rx {
            print_block(out, &f);
            finished.push(f);
        }
    });
    finished.sort_by_key(|f| order.iter().position(|n| *n == f.name));
    finished
}

/// The names of the steps that failed, in order.
pub fn failed(finished: &[Finished]) -> Vec<&str> {
    finished
        .iter()
        .filter(|f| !f.passed)
        .map(|f| f.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `cmd.exe` step that prints `lines` lines `<tag> <n>`, then exits with `code`.
    fn cmd(tag: &str, lines: u32, code: i32) -> Command {
        shell(&format!(
            "(for /l %i in (1,1,{lines}) do @echo {tag} %i) & exit {code}"
        ))
    }

    /// `cmd.exe /d /c <line>`, the line passed as is (cmd.exe parses its command line itself).
    fn shell(line: &str) -> Command {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(r"C:\Windows\System32\cmd.exe");
        c.raw_arg(format!("/d /c {line}"));
        c
    }

    fn command_for(name: &str) -> Command {
        match name {
            "fails" => cmd("fails", 50, 3),
            "stderr" => shell("echo to-stdout & echo to-stderr 1>&2 & exit 0"),
            "missing" => Command::new(r"C:\no\such\program.exe"),
            slow if slow.starts_with("slow") => shell("ping -n 60 127.0.0.1 >nul"),
            other => cmd(other, 400, 0),
        }
    }

    /// The time limit of a test step: tiny for the steps named `slow`, generous for the others.
    fn limit_for(name: &str) -> Duration {
        if name.starts_with("slow") {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(120)
        }
    }

    fn run(lanes: &[&[&str]]) -> (Vec<Finished>, String) {
        let mut out = Vec::new();
        let finished = run_lanes(lanes, command_for, limit_for, &mut out);
        (finished, String::from_utf8(out).expect("utf-8 output"))
    }

    /// Whether the process `pid` runs (`tasklist` prints a CSV row with the quoted id; its messages are
    /// localized, the row is not).
    fn alive(pid: u32) -> bool {
        let out = Command::new(r"C:\Windows\System32\tasklist.exe")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!(",\"{pid}\","))
    }

    /// The helper of `kill_tree_ends_a_process_the_child_started`, run by it as a process of this test binary:
    /// writes its process id to the file the variable names, then waits for two minutes. A no-op in a normal run.
    #[test]
    #[ignore = "a helper process started by the timeout tests"]
    fn grandchild_helper() {
        if let Some(path) = std::env::var_os("PERFY_XTASK_GRANDCHILD_PID_FILE") {
            std::fs::write(path, std::process::id().to_string()).expect("write the process id");
            std::thread::sleep(Duration::from_secs(120));
        }
    }

    /// Item 333: a step that runs past its limit fails with the timeout in its block, quickly, and the steps of
    /// the other lanes and the next steps of its own lane still run.
    #[test]
    fn a_step_past_its_limit_is_killed_and_failed_and_the_other_lanes_finish() {
        let start = Instant::now();
        let (finished, out) = run(&[&["slow", "after"], &["beside"]]);
        let took = start.elapsed();
        assert!(took < Duration::from_secs(40), "{took:?}\n{out}");
        assert_eq!(failed(&finished), ["slow"]);
        assert!(finished[0].timed_out && !finished[1].timed_out);
        assert!(
            out.contains("check: slow timed out after 1 s; its process tree was killed"),
            "{out}"
        );
        assert!(out.contains("check: slow FAILED ("), "{out}");
        assert!(
            out.contains("check: after ok (") && out.contains("check: beside ok ("),
            "{out}"
        );
    }

    /// Item 333: the kill reaches the whole step, not only its first process: `ping` is a child of the `cmd.exe`
    /// the step runs, and a left-over one would hold the step's output open for the whole drain time.
    #[test]
    fn a_killed_step_does_not_leave_its_child_holding_the_output() {
        let start = Instant::now();
        let finished = run_captured(
            "slow-ping",
            shell("ping -n 60 127.0.0.1 >nul & ping -n 60 127.0.0.1"),
            Duration::from_secs(1),
        );
        let text = String::from_utf8_lossy(&finished.output);
        assert!(finished.timed_out && !finished.passed, "{text}");
        assert!(!text.contains("still held its output open"), "{text}");
        assert!(start.elapsed() < DRAIN, "{text}");
    }

    /// Item 333: a step under its limit is not touched.
    #[test]
    fn a_step_under_its_limit_passes() {
        let finished = run_captured("quick", cmd("quick", 3, 0), Duration::from_secs(120));
        assert!(finished.passed && !finished.timed_out);
        let text = String::from_utf8_lossy(&finished.output);
        assert!(
            !text.contains("timed out") && text.contains("quick 3"),
            "{text}"
        );
    }

    /// Item 333: `kill_tree` ends a process the child started (a grandchild of the caller): the child is a
    /// `cmd.exe` that runs this test binary as its own child, which waits for two minutes.
    #[test]
    fn kill_tree_ends_a_process_the_child_started() {
        let dir = std::env::temp_dir().join(format!("perfy-xtask-gaterun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the test folder");
        let pid_file = dir.join("grandchild.pid");
        let exe = std::env::current_exe().expect("this test binary");
        let mut child = shell(&format!(
            "\"\"{}\" --ignored --exact gaterun::tests::grandchild_helper\"",
            exe.display()
        ))
        .env("PERFY_XTASK_GRANDCHILD_PID_FILE", &pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the child");
        let start = Instant::now();
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "the grandchild did not start"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(alive(pid), "the grandchild runs before the kill");
        kill_tree(&mut child);
        let start = Instant::now();
        while alive(pid) && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let survived = alive(pid);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!survived, "the grandchild {pid} survived kill_tree");
    }

    /// Item 333: `output_within` reports a process past its limit as a timeout error, and returns the output of
    /// one under it.
    #[test]
    fn output_within_times_a_process_out_and_returns_the_output_of_a_quick_one() {
        let start = Instant::now();
        let error = output_within(
            &mut shell("ping -n 60 127.0.0.1 >nul"),
            Duration::from_secs(1),
        )
        .expect_err("a timeout");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("timed out after 1 s"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(40));
        let out = output_within(
            &mut shell("echo to-stdout & echo to-stderr 1>&2 & exit 3"),
            Duration::from_secs(120),
        )
        .expect("a result");
        assert_eq!(out.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&out.stdout).contains("to-stdout"));
        assert!(String::from_utf8_lossy(&out.stderr).contains("to-stderr"));
    }

    /// Item 333: `status_within` ends a process past its limit with a timeout error.
    #[test]
    fn status_within_times_a_process_out() {
        let error = status_within(
            &mut shell("ping -n 60 127.0.0.1 >nul"),
            Duration::from_secs(1),
        )
        .expect_err("a timeout");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        let status =
            status_within(&mut shell("exit 0"), Duration::from_secs(120)).expect("a status");
        assert!(status.success());
    }

    #[test]
    fn a_failing_step_fails_the_gate_and_the_others_still_run() {
        let (finished, out) = run(&[&["fails", "after"], &["beside"]]);
        assert_eq!(failed(&finished), ["fails"]);
        assert_eq!(
            finished.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["fails", "after", "beside"]
        );
        assert!(out.contains("check: fails FAILED ("), "{out}");
        assert!(out.contains("check: after ok ("), "{out}");
    }

    #[test]
    fn a_step_that_cannot_start_fails_with_the_reason() {
        let (finished, out) = run(&[&["missing"]]);
        assert_eq!(failed(&finished), ["missing"]);
        assert!(out.contains("cannot run the step:"), "{out}");
    }

    #[test]
    fn standard_error_is_captured_with_standard_output() {
        let (finished, _) = run(&[&["stderr"]]);
        let text = String::from_utf8_lossy(&finished[0].output);
        assert!(
            text.contains("to-stdout") && text.contains("to-stderr"),
            "{text}"
        );
    }

    /// Four steps that each print 400 lines at the same time: each step's lines form one block, in order, between
    /// its header and its result line.
    #[test]
    fn outputs_of_concurrent_steps_never_interleave() {
        let names = ["a", "b", "c", "d"];
        let (finished, out) = run(&[&["a"], &["b"], &["c"], &["d"]]);
        assert!(failed(&finished).is_empty());
        let lines: Vec<&str> = out.lines().map(str::trim).collect();
        for name in names {
            let header = lines
                .iter()
                .position(|l| *l == format!("check: ---- {name} ----"))
                .expect("a header per step");
            let block: Vec<String> = (1..=400).map(|i| format!("{name} {i}")).collect();
            assert_eq!(
                lines[header + 1..header + 401],
                block[..],
                "the block of {name} is interrupted"
            );
            assert!(lines[header + 401].starts_with(&format!("check: {name} ok (")));
        }
    }
}
