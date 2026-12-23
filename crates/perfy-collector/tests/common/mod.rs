//! Shared helpers of the console-host pipe tests: a console host with the synthetic source on a fresh
//! `perfy-test-<uuid>` pipe, and raw-connection helpers.

#![allow(dead_code)]

use perfy_ipc::client::{
    Client, ClientError, ExpectedOwner, ServerCheck, ServerPid, open_authenticated,
};
use perfy_ipc::conn::{FrameConn, Incoming};
use perfy_ipc::name::test_name;
use perfy_model::identity::SeriesId;
use perfy_testkit::TestDir;
use perfy_wire::frame::MAX_REQUEST_PAYLOAD;
use perfy_wire::ui::{
    CatalogReply, ClientKind, ClientMessage, ErrorCode, Reply, Request, ServerMessage,
};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const WAIT: Duration = Duration::from_secs(10);

/// The cap of a wait for a state that depends on the host's ticks, under a loaded machine.
pub const LOAD_WAIT: Duration = Duration::from_secs(60);

pub fn exe() -> Command {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
}

/// A console host serving a fresh `perfy-test-<uuid>` pipe.
pub struct Host {
    pub child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    pub name: String,
    pub dir: TestDir,
}

impl Host {
    /// Starts the host with the synthetic source and waits until its pipe listens.
    pub fn start(label: &str) -> Host {
        Host::start_on(label, &test_name())
    }

    pub fn start_on(label: &str, name: &str) -> Host {
        Host::spawn(TestDir::new(label), name)
    }

    /// Starts the host with the native source (this machine's providers and the online classifier).
    pub fn start_native(label: &str) -> Host {
        Host::spawn_source(TestDir::new(label), &test_name(), "native")
    }

    /// Starts the host with `config` as `<data-dir>\config.toml`.
    pub fn start_with_config(label: &str, config: &str) -> Host {
        let dir = TestDir::new(label);
        std::fs::create_dir(dir.join("data")).expect("data directory");
        std::fs::write(dir.join("data").join("config.toml"), config).expect("config.toml");
        Host::spawn(dir, &test_name())
    }

    /// Starts the host after `prepare` filled its data directory (created empty).
    pub fn start_prepared(label: &str, prepare: impl FnOnce(&std::path::Path)) -> Host {
        let dir = TestDir::new(label);
        std::fs::create_dir(dir.join("data")).expect("data directory");
        prepare(&dir.join("data"));
        Host::spawn(dir, &test_name())
    }

    fn spawn(dir: TestDir, name: &str) -> Host {
        Host::spawn_source(dir, name, "synthetic")
    }

    fn spawn_source(dir: TestDir, name: &str, source: &str) -> Host {
        let (child, stdin, lines) = Host::launch(&dir, name, source);
        let mut host = Host {
            child,
            stdin,
            lines,
            name: name.to_owned(),
            dir,
        };
        host.expect_line("listening");
        host
    }

    fn launch(
        dir: &TestDir,
        name: &str,
        source: &str,
    ) -> (Child, Option<ChildStdin>, mpsc::Receiver<String>) {
        let mut child = exe()
            .arg("--console")
            .arg("--data-dir")
            .arg(dir.join("data"))
            .args(["--pipe", name, "--source", source, "--interval-s", "3600"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary starts");
        let stdin = child.stdin.take();
        let (send, lines) = mpsc::channel();
        let stdout = child.stdout.take().expect("stdout");
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        (child, stdin, lines)
    }

    /// Stops the host with `q`, then starts it again on the same data directory and pipe name (synthetic
    /// source) and waits until its pipe listens.
    pub fn restart(&mut self) {
        self.stop();
        let (child, stdin, lines) = Host::launch(&self.dir, &self.name, "synthetic");
        self.child = child;
        self.stdin = stdin;
        self.lines = lines;
        self.expect_line("listening");
    }

    /// Waits for a stdout line containing `text`.
    pub fn expect_line(&mut self, text: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(text) => return line,
                Ok(_) => {}
                Err(_) => panic!("no line with {text:?} from the console host"),
            }
        }
    }

    /// Writes one command line to the host's standard input.
    pub fn command(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{line}").expect("write a command");
        stdin.flush().expect("flush");
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn db(&self) -> PathBuf {
        self.dir.join("data").join("perfy.db")
    }

    pub fn check(&self) -> ServerCheck {
        ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Is(self.pid()),
        }
    }

    pub fn client(&self) -> Client {
        Client::connect(&self.name, &self.check(), ClientKind::Cli, WAIT).expect("client")
    }

    /// Waits for the host to exit on its own.
    pub fn wait_exit(&mut self, limit: Duration) -> (ExitStatus, String) {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                let mut stderr = String::new();
                if let Some(mut e) = self.child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut e, &mut stderr);
                }
                return (status, stderr);
            }
            assert!(start.elapsed() < limit, "the console host did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stops the host with `q` and returns its exit status.
    pub fn stop(&mut self) -> ExitStatus {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "q");
        }
        let (status, stderr) = self.wait_exit(WAIT);
        assert!(status.success(), "{stderr}");
        self.expect_line("stopped (stop requested)");
        status
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Server(r) => r.code,
        other => panic!("not a server error: {other}"),
    }
}

/// Reads the next server message of a raw connection.
pub fn next_message(c: &mut FrameConn) -> Option<ServerMessage> {
    match c.read_frame(Instant::now() + WAIT).expect("read") {
        Incoming::Frame(p) => Some(ServerMessage::from_payload(&p).expect("decodes")),
        Incoming::Closed => None,
        Incoming::TimedOut => panic!("no answer in time"),
    }
}

pub fn raw(host: &Host) -> FrameConn {
    open_authenticated(&host.name, &host.check(), WAIT)
        .expect("authenticated")
        .0
}

pub fn send(c: &mut FrameConn, req_id: u64, request: Request) {
    let payload = ClientMessage { req_id, request }
        .to_payload()
        .expect("encodes");
    c.write_payload(&payload, MAX_REQUEST_PAYLOAD, WAIT)
        .expect("written");
}

pub fn error_code(m: Option<ServerMessage>) -> ErrorCode {
    match m {
        Some(ServerMessage::Error(e)) => e.code,
        other => panic!("not an error: {other:?}"),
    }
}

/// The catalogue's id of a synthetic metric, once the host has published it (the first tick registers it): asked
/// again until it is there, up to `LOAD_WAIT`, instead of after a fixed sleep (BC-2891).
pub fn series_id(c: &mut Client, metric: &str) -> SeriesId {
    let deadline = Instant::now() + LOAD_WAIT;
    loop {
        match c
            .request(Request::Catalog { epoch: 0 }, WAIT)
            .expect("catalog")
        {
            Reply::Catalog(CatalogReply::Full { series, .. }) => {
                if let Some(e) = series.iter().find(|e| e.desc.key.metric.as_str() == metric) {
                    return e.id;
                }
            }
            other => panic!("{other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "the catalogue did not list {metric}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The output of `client <request>` once it contains `needle`, asked again every 100 ms up to `LOAD_WAIT` (a state
/// the host publishes within some ticks, not within a fixed time: BC-2891).
pub fn cli_until(host: &Host, request: &[&str], needle: &str) -> String {
    let deadline = Instant::now() + LOAD_WAIT;
    loop {
        let out = cli(host, request);
        if out.contains(needle) {
            return out;
        }
        assert!(
            Instant::now() < deadline,
            "no {needle:?} in the output of {request:?}: {out}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn cli(host: &Host, request: &[&str]) -> String {
    let out = exe()
        .args(["client", "--pipe", &host.name])
        .args(request)
        .output()
        .expect("the binary starts");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}
