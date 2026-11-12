//! The concurrent runner of `cargo xtask check` (#213 GATE-SPEED): the gate's steps run in lanes, the steps of one
//! lane one after the other and the lanes at the same time. Each step runs in its own process (`cargo xtask check
//! --step <name>`) whose standard output and error go into one pipe, so its whole output, in the order it was
//! written, is printed as one labelled block when the step ends: the outputs of steps that run at the same time
//! never interleave.

use std::io::{Read, Write};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long the output of a step that has ended is still read: a process the step started and left running keeps
/// the pipe open, and the gate must not wait for it.
const DRAIN: Duration = Duration::from_secs(10);

/// A finished step: its name, whether it passed, how long it took and its whole output (standard output and error
/// in the order they were written).
#[derive(Debug)]
pub struct Finished {
    pub name: String,
    pub passed: bool,
    pub secs: f64,
    pub output: Vec<u8>,
}

/// Runs `command` with its standard output and error into one pipe, and waits for it. A command that cannot be
/// started is a failed step whose output says why.
pub fn run_captured(name: &str, mut command: Command) -> Finished {
    let start = Instant::now();
    let (passed, output) = match captured(&mut command) {
        Ok(r) => r,
        Err(e) => (false, format!("cannot run the step: {e}\n").into_bytes()),
    };
    Finished {
        name: name.to_owned(),
        passed,
        secs: start.elapsed().as_secs_f64(),
        output,
    }
}

fn captured(command: &mut Command) -> std::io::Result<(bool, Vec<u8>)> {
    let (mut reader, writer) = std::io::pipe()?;
    command.stdout(writer.try_clone()?).stderr(writer);
    let mut child = command.spawn()?;
    // The command holds the parent's copies of the write end: replace them, or the pipe never reports its end.
    command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = mpsc::channel();
    let sink = Arc::clone(&buffer);
    // Detached: if a process the step started keeps the pipe open, this thread outlives the step (DRAIN).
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
    let status = child.wait()?;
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
    Ok((status.success(), output))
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
/// process; writes each step's block to `out` as the step ends. Returns the finished steps in the order of
/// `lanes` (lane by lane), whatever order they ended in.
pub fn run_lanes<F>(lanes: &[&[&str]], command_for: F, out: &mut dyn Write) -> Vec<Finished>
where
    F: Fn(&str) -> Command + Sync,
{
    let order: Vec<&str> = lanes.iter().flat_map(|l| l.iter().copied()).collect();
    let mut finished: Vec<Finished> = Vec::new();
    let (tx, rx) = mpsc::channel::<Finished>();
    std::thread::scope(|s| {
        for lane in lanes {
            let tx = tx.clone();
            let command_for = &command_for;
            s.spawn(move || {
                for name in lane.iter() {
                    if tx.send(run_captured(name, command_for(name))).is_err() {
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
            other => cmd(other, 400, 0),
        }
    }

    fn run(lanes: &[&[&str]]) -> (Vec<Finished>, String) {
        let mut out = Vec::new();
        let finished = run_lanes(lanes, command_for, &mut out);
        (finished, String::from_utf8(out).expect("utf-8 output"))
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
