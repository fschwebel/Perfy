//! One window per user session (ui.md §1.1), through the debug-only test seam `perfy ui --test-instance <name>`: the
//! mutex `Local\<name>` and a hidden stand-in window of class `<name>` replace the production name and the eframe
//! window, so these tests never touch the user's own Perfy window.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy::ui::single::{PEER_WAIT, STAND_IN_READY};
use perfy_win::session::SingleInstance;
use perfy_win::window::{SessionMessage, SessionWindow, send_to_process};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Upper bound for a process start or exit in these tests (the machine may be busy with parallel builds).
const PATIENCE: Duration = Duration::from_secs(30);

/// A `perfy ui --test-instance` process whose standard output is read on a thread.
struct Ui {
    child: Child,
    ready: mpsc::Receiver<()>,
    stderr: std::thread::JoinHandle<String>,
}

fn start(name: &str) -> Ui {
    let mut child = Command::new(env!("CARGO_BIN_EXE_perfy"))
        .args(["ui", "--test-instance", name])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("perfy starts");
    let (tx, ready) = mpsc::channel();
    let stdout = child.stdout.take().expect("stdout");
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains(STAND_IN_READY) {
                let _ = tx.send(());
            }
        }
    });
    let stderr = child.stderr.take().expect("stderr");
    let stderr = std::thread::spawn(move || std::io::read_to_string(stderr).unwrap_or_default());
    Ui {
        child,
        ready,
        stderr,
    }
}

/// Waits for `ui` to exit and returns its status and standard error.
fn finish(mut ui: Ui) -> (ExitStatus, String) {
    let end = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = ui.child.try_wait().expect("try_wait") {
            break status;
        }
        if Instant::now() > end {
            let _ = ui.child.kill();
            panic!("perfy did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    (status, ui.stderr.join().expect("stderr thread"))
}

/// Closes the stand-in window of `ui` (class `name`) and returns its exit status and standard error.
fn close(ui: Ui, name: &str) -> (ExitStatus, String) {
    let delivered = send_to_process(ui.child.id(), name, SessionMessage::Close).expect("WM_CLOSE");
    assert_eq!(delivered, 1, "the stand-in window");
    finish(ui)
}

#[test]
fn os_a_second_window_process_brings_the_first_forward_and_exits_0() {
    if !cfg!(debug_assertions) {
        return; // the seam exists in debug builds only
    }
    let name = perfy_ipc::name::test_name();
    let first = start(&name);
    first
        .ready
        .recv_timeout(PATIENCE)
        .expect("the first window");
    let first_pid = first.child.id();

    let second = start(&name);
    let (status, stderr) = finish(second);
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains(&format!("Perfy is already open (process {first_pid})")),
        "{stderr}"
    );

    // The first one is untouched and still runs.
    let mut first = first;
    assert!(first.child.try_wait().expect("try_wait").is_none());
    let (status, stderr) = close(first, &name);
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
}

/// Another process of the session holds the name and even shows a window of the right class, but it is not
/// `perfy.exe`: the new process opens its window after the wait instead of giving up (no denial of service).
#[test]
fn os_a_squatted_name_falls_back_to_a_normal_start() {
    if !cfg!(debug_assertions) {
        return;
    }
    let name = perfy_ipc::name::test_name();
    let squat = SingleInstance::acquire(&format!(r"Local\{name}"))
        .expect("the mutex")
        .expect("a fresh name");
    let stop = Arc::new(AtomicBool::new(false));
    let decoy = {
        let (name, stop) = (name.clone(), Arc::clone(&stop));
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let window = SessionWindow::create(&name).expect("the decoy window");
            tx.send(()).expect("send");
            window.run(&stop, |_| {});
        });
        rx.recv_timeout(PATIENCE).expect("the decoy window");
        worker
    };

    let started = Instant::now();
    let ui = start(&name);
    ui.ready
        .recv_timeout(PATIENCE)
        .expect("the window opens anyway");
    assert!(started.elapsed() >= PEER_WAIT, "{:?}", started.elapsed());
    let (status, stderr) = close(ui, &name);
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("no Perfy window"), "{stderr}");
    assert!(stderr.contains("opening the window anyway"), "{stderr}");

    stop.store(true, Ordering::SeqCst);
    decoy.join().expect("decoy thread");
    drop(squat);
}

/// The command-line clients never take the window path: they answer at once with their own exit codes and say
/// nothing about another instance, whether or not a window instance runs.
#[test]
fn os_command_line_clients_ignore_the_single_instance() {
    let name = perfy_ipc::name::test_name();
    let window = cfg!(debug_assertions).then(|| {
        let ui = start(&name);
        ui.ready.recv_timeout(PATIENCE).expect("the window");
        ui
    });
    for (args, code) in [
        (&["--version"][..], 0),
        (&["--help"][..], 0),
        (&["report", "--no-such-option"][..], 2),
        (&["export", "--no-such-option"][..], 2),
        (&["mark", "--no-such-option"][..], 2),
        (&["run", "--no-such-option"][..], 2),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_perfy"))
            .args(args)
            .output()
            .expect("perfy starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {stderr}");
        for text in ["already open", "single-instance", "Perfy window"] {
            assert!(!stderr.contains(text), "{args:?}: {stderr}");
        }
    }
    if let Some(ui) = window {
        let (status, stderr) = close(ui, &name);
        assert_eq!(status.code(), Some(0), "{stderr}");
    }
}
