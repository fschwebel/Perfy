//! The pinned PresentMon 2.5.1 on this machine (M8, tier `hw`, non-elevated; `cargo nextest run --profile hw`).
//!
//! Needs the executable fetched by `cargo xtask tools presentmon-fetch` into
//! `%LOCALAPPDATA%\Perfy-tools\presentmon-2.5.1\`, and, for the capture tests, the current user's token in
//! Performance Log Users (S-1-5-32-559; the ETW session needs it), and an unlocked session with the display on: the
//! WPF test window (topmost) renders at the display rate only then (about 9 fps was measured otherwise). Without the membership (after the DD2 step,
//! DEC-96) the capture tests print why and pass without capturing: frame timing then runs only in the service.
//!
//! The tools folder is user-writable, so the production launcher and `vendor::verify_pinned` refuse it
//! (`UnsafeDirectoryAcl`, tested in `frametiming::child` and below). The launcher here performs every other check
//! of `verify_pinned` on a held handle
//! (one link, SHA-256, no version resource, Authenticode signer) and starts the child through the same
//! process creation as `child::spawn` (`child::spawn_unverified_for_tests`, R2-F04) with the production arguments,
//! environment, job and mitigation words.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_collect::frametiming::check::SnapshotCheck;
use perfy_collect::frametiming::child::{self, Child, LaunchError, Launcher};
use perfy_collect::frametiming::pin;
use perfy_collect::frametiming::reduce::reduce;
use perfy_collect::frametiming::supervisor::{FrameTiming, Limits, Target};
use perfy_testkit::TestDir;
use perfy_win::helper::policy;
use perfy_win::trust::SignatureKind;
use perfy_win::vendor::{self, HeldFile, Refusal, VersionRule};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The production target check (SG4-F02).
fn snapshot_check() -> Box<SnapshotCheck> {
    Box::new(SnapshotCheck::new().expect("process reader"))
}

/// The capture key of a running process: its PID, CreateTime and session from a snapshot.
fn target_of(pid: u32) -> Target {
    perfy_win::nt::processes()
        .expect("snapshot")
        .iter()
        .find(|p| p.info.pid == u64::from(pid))
        .map(|p| Target {
            pid,
            create_time: p.info.create_time,
            session: p.info.session_id,
        })
        .expect("the process runs")
}

const PERFORMANCE_LOG_USERS: &str = "S-1-5-32-559";

fn tool() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    let path = PathBuf::from(local)
        .join("Perfy-tools")
        .join(format!("presentmon-{}", pin::RELEASE))
        .join(pin::FILE_NAME);
    assert!(
        path.is_file(),
        "{} is missing: run cargo xtask tools presentmon-fetch",
        path.display()
    );
    path
}

fn text(p: &std::path::Path) -> String {
    p.to_str().expect("Unicode path").to_owned()
}

/// Whether this process's token holds Performance Log Users (enabled).
fn in_performance_log_users() -> bool {
    perfy_win::process::token_dump()
        .expect("token")
        .groups
        .iter()
        .any(|(sid, attrs)| sid == PERFORMANCE_LOG_USERS && attrs & 0x4 != 0)
}

fn session() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!("perfy-test-{}-{nanos:x}", std::process::id())
}

fn own_sddl() -> String {
    let me = perfy_win::token::process_user_sid().expect("user SID");
    format!("O:{me}D:P(A;;FA;;;{me})")
}

/// The production checks but the folder ACLs, on a held handle; then the production start.
struct ToolLauncher {
    exe: String,
    session: String,
    policy: [u64; 2],
}

impl Launcher for ToolLauncher {
    fn session(&self) -> &str {
        &self.session
    }

    fn launch(&mut self, pid: u32) -> Result<Child, LaunchError> {
        let mut held = HeldFile::open(&self.exe).map_err(LaunchError::Refused)?;
        let bytes = held.read_all().map_err(LaunchError::Refused)?;
        vendor::check_pinned_contents(&bytes, &child::vendor_pin())
            .map_err(LaunchError::Refused)?;
        held.check_signature(SignatureKind::Embedded, pin::SIGNER)
            .map_err(LaunchError::Refused)?;
        let dir = self
            .exe
            .rsplit_once('\\')
            .map(|(d, _)| d.to_owned())
            .unwrap_or_default();
        let env = child::environment().map_err(LaunchError::Spawn)?;
        let args = child::arguments(pid, &self.session);
        // `held` (and its handle, which shares neither write nor delete) lives until after the start, as in
        // `VerifiedFile::while_held`; `HeldFile::while_held` is private (R26c-F01), `verify_pinned` refuses
        // the user-writable tools folder (UnsafeDirectoryAcl, R26c-F02), and `child::spawn` takes only a
        // `VerifiedFile` (R2-F04).
        let started = child::spawn_unverified_for_tests(
            held.path(),
            &args,
            &dir,
            &env,
            self.policy,
            &own_sddl(),
        );
        drop(held);
        started.map_err(LaunchError::Spawn)
    }
}

#[test]
fn hw_presentmon_the_fetched_executable_matches_the_pin() {
    let exe = text(&tool());
    let mut held = HeldFile::open(&exe).expect("one link, no reparse point");
    let bytes = held.read_all().expect("read");
    assert_eq!(
        vendor::check_pinned_contents(&bytes, &child::vendor_pin()),
        Ok(())
    );
    assert_eq!(
        perfy_win::pe::file_version(&bytes),
        None,
        "no version resource"
    );
    assert_eq!(
        held.check_signature(SignatureKind::Embedded, pin::SIGNER),
        Ok(())
    );
    assert!(matches!(
        held.check_signature(SignatureKind::Embedded, "Advanced Micro Devices"),
        Err(Refusal::SignerMismatch { .. })
    ));
    drop(held);
    // R26c-F02: the production check refuses the user-writable tools folder before the hash.
    assert_eq!(
        vendor::verify_pinned(&exe, &child::vendor_pin())
            .err()
            .map(|r| r.class()),
        Some(vendor::RefusalClass::UnsafeDirectoryAcl)
    );
}

#[test]
fn hw_presentmon_tampered_unsigned_renamed_and_linked_copies_are_refused() {
    let exe = tool();
    let dir = TestDir::new("presentmon-copies");
    let canonical = std::fs::canonicalize(dir.path()).expect("canonical");
    let root = text(&canonical);
    let root = root.strip_prefix("\\\\?\\").unwrap_or(&root).to_owned();
    let pin = child::vendor_pin();

    // Tampered: one byte of the code section changed. The hash refuses it; so does the signature.
    let mut bytes = std::fs::read(&exe).expect("read");
    let i = bytes.len() / 2;
    bytes[i] ^= 0x01;
    let tampered = format!("{root}\\tampered.exe");
    std::fs::write(&tampered, &bytes).expect("write");
    let mut held = HeldFile::open(&tampered).expect("open");
    let read = held.read_all().expect("read");
    assert!(matches!(
        vendor::check_pinned_contents(&read, &pin),
        Err(Refusal::HashMismatch { .. })
    ));
    assert!(matches!(
        held.check_signature(SignatureKind::Embedded, pin::SIGNER),
        Err(Refusal::Signature(_))
    ));
    drop(held);

    // Unsigned: an executable without a signature, even if it were pinned by hash.
    let unsigned = format!("{root}\\unsigned.exe");
    std::fs::copy(std::env::current_exe().expect("self"), &unsigned).expect("copy");
    let held = HeldFile::open(&unsigned).expect("open");
    assert!(matches!(
        held.check_signature(SignatureKind::Embedded, pin::SIGNER),
        Err(Refusal::Signature(_))
    ));
    drop(held);

    // Renamed: the launcher starts only <install folder>\<pinned name>; a copy under another name is never
    // looked at.
    std::fs::copy(&exe, format!("{root}\\PresentMon.exe")).expect("copy");
    let mut l =
        child::PinnedLauncher::new(&root, "perfy-test-renamed", &own_sddl()).expect("launcher");
    assert!(matches!(l.launch(4), Err(LaunchError::NotInstalled)));

    // The pinned name in a user-writable folder: refused before the hash.
    let named = format!("{root}\\{}", pin::FILE_NAME);
    std::fs::copy(&exe, &named).expect("copy");
    let e = l.launch(4).expect_err("refused");
    assert_eq!(
        e.reason(),
        perfy_model::status::ReasonCode::UnsafeDirectoryAcl,
        "{e}"
    );

    // A second name (hard link) for the pinned file: refused by the one-link rule.
    std::fs::hard_link(&named, format!("{root}\\linked.exe")).expect("hard link");
    assert!(matches!(
        HeldFile::open(&named),
        Err(Refusal::HardLinks { links: 2 })
    ));
    let _ = VersionRule::Absent;
}

/// A WPF window animating at the display rate in a Windows PowerShell 5.1 process, for `seconds`.
fn test_window(dir: &TestDir, seconds: u32) -> std::process::Child {
    let script = dir.join("window.ps1");
    let body = format!(
        "Add-Type -AssemblyName PresentationFramework\r\n\
         $x = '<Window xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml/presentation\" Title=\"perfy-test\" Width=\"320\" Height=\"240\" Background=\"Black\" Topmost=\"True\" ShowActivated=\"False\"><Canvas><Rectangle Width=\"80\" Height=\"80\" Fill=\"Gray\" Canvas.Left=\"20\" Canvas.Top=\"60\"><Rectangle.RenderTransform><RotateTransform CenterX=\"40\" CenterY=\"40\"/></Rectangle.RenderTransform><Rectangle.Triggers><EventTrigger RoutedEvent=\"Loaded\"><BeginStoryboard><Storyboard RepeatBehavior=\"Forever\"><DoubleAnimation Storyboard.TargetProperty=\"RenderTransform.Angle\" From=\"0\" To=\"360\" Duration=\"0:0:2\"/></Storyboard></BeginStoryboard></EventTrigger></Rectangle.Triggers></Rectangle></Canvas></Window>'\r\n\
         $w = [Windows.Markup.XamlReader]::Parse($x)\r\n\
         $t = New-Object Windows.Threading.DispatcherTimer\r\n\
         $t.Interval = [TimeSpan]::FromSeconds({seconds})\r\n\
         $t.Add_Tick({{ $w.Close() }})\r\n\
         $t.Start()\r\n\
         [void]$w.ShowDialog()\r\n"
    );
    std::fs::write(&script, body).expect("script");
    let root = perfy_win::oscheck::system_root().expect("Windows folder");
    std::process::Command::new(format!(
        r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"
    ))
    .args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ])
    .arg(&script)
    .spawn()
    .expect("test window")
}

/// Captures the test window for `seconds` through the supervisor; returns (rows per second of the last
/// whole seconds, the report totals, the session name).
/// The capture waits up to [`FIRST_ROWS`] for the first frames (PresentMon starts its session in about 2 s, then
/// writes in bursts through its buffered output), then runs `seconds` more. Returns (rows per second, the last
/// report with every row, the session name, the time the capture ran).
fn capture(
    policy: [u64; 2],
    seconds: u64,
) -> Option<(
    Vec<usize>,
    perfy_collect::frametiming::supervisor::Report,
    String,
    Duration,
)> {
    capture_after(policy, seconds, &|| {})
}

/// [`capture`], running `prepare` in this process after the test window started and before PresentMon does.
fn capture_after(
    policy: [u64; 2],
    seconds: u64,
    prepare: &dyn Fn(),
) -> Option<(
    Vec<usize>,
    perfy_collect::frametiming::supervisor::Report,
    String,
    Duration,
)> {
    let dir = TestDir::new("presentmon-window");
    let mut window = test_window(&dir, u32::try_from(seconds + 40).unwrap_or(60));
    // Let the window appear and start animating.
    std::thread::sleep(Duration::from_secs(4));
    prepare();
    let session = session();
    let launcher = ToolLauncher {
        exe: text(&tool()),
        session: session.clone(),
        policy,
    };
    let limits = Limits {
        backoff_min: Duration::from_secs(5),
        ..Limits::default()
    };
    let started = Instant::now();
    let t = FrameTiming::start(Box::new(launcher), snapshot_check(), limits).expect("start");
    t.set_target(Some(target_of(window.id())));
    let mut per_second = Vec::new();
    let mut last;
    let mut rows = Vec::new();
    let mut first: Option<Instant> = None;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let mut r = t.take();
        per_second.push(r.rows.len());
        if first.is_none() && !r.rows.is_empty() {
            first = Some(Instant::now());
        }
        rows.append(&mut r.rows);
        let stopped = !r.running && r.problem.is_some();
        last = r;
        let done = match first {
            Some(f) => f.elapsed() >= Duration::from_secs(seconds),
            None => started.elapsed() >= FIRST_ROWS || stopped,
        };
        if done {
            break;
        }
    }
    let elapsed = started.elapsed();
    let running = last.running;
    let child = last.child_pid;
    t.stop();
    let _ = window.kill();
    let _ = window.wait();
    if let Some(pid) = child {
        assert!(
            !perfy_win::nt::processes()
                .expect("snapshot")
                .iter()
                .any(|p| p.info.pid == u64::from(pid)),
            "PresentMon {pid} survived the stop"
        );
    }
    if !running && rows.is_empty() {
        eprintln!("no capture: {:?}", last.problem);
        return None;
    }
    last.rows = rows;
    Some((per_second, last, session, elapsed))
}

/// The longest wait for the first frames of a capture.
const FIRST_ROWS: Duration = Duration::from_secs(20);

/// The capture of a real window under the production policy, its rate, its cost and the session cleanup.
#[test]
fn hw_presentmon_captures_a_test_window_within_its_budget() {
    if !in_performance_log_users() {
        eprintln!(
            "skipped: this token is not in Performance Log Users (S-1-5-32-559); frame timing runs only in \
             the service (DEC-96)"
        );
        return;
    }
    let seconds = 12;
    let (tsc0, qpc0) = (perfy_win::selfproc::tsc(), perfy_win::clock::qpc_now());
    let (per_second, report, session, elapsed) = capture(child::mitigation_policy(), seconds)
        .expect("PresentMon ran under the production policy");
    let (tsc1, qpc1) = (perfy_win::selfproc::tsc(), perfy_win::clock::qpc_now());
    let tsc_hz =
        (tsc1 - tsc0) as f64 * perfy_win::clock::qpc_frequency() as f64 / (qpc1 - qpc0) as f64;
    let rows = &report.rows;
    eprintln!("rows per second: {per_second:?}");
    assert!(rows.len() > 300, "{} rows", rows.len());
    assert_eq!(report.totals.parsed.dropped(), 0, "{:?}", report.totals);
    let steady = reduce(&rows[rows.len().saturating_sub(120)..]).expect("frames");
    eprintln!("steady second: {steady:?}");
    assert!(
        (40.0..=75.0).contains(&steady.fps.unwrap_or(0.0)),
        "{steady:?}"
    );
    // The budget: at most 1.5 % of one core (sensors.md §1), from the child's cycles over the capture.
    let cpu_s = report.totals.cpu_cycles as f64 / tsc_hz;
    let wall_s = elapsed.as_secs_f64();
    let share = cpu_s / wall_s;
    eprintln!(
        "PresentMon CPU {cpu_s:.3} s over {wall_s:.1} s (start included) = {:.2} % of one core; peak memory {} KiB; starts {}",
        share * 100.0,
        report.totals.peak_memory >> 10,
        report.totals.starts
    );
    assert!(
        share <= 0.015,
        "PresentMon used {:.2} % of one core",
        share * 100.0
    );
    assert_eq!(report.totals.starts, 1);
    // The stop ended the ETW session by its name.
    assert!(
        !perfy_win::etw::session_exists(&session).expect("query"),
        "the session outlived the stop"
    );
}

/// Which optional mitigations PresentMon tolerates (measurement for security-architecture.md §5): each set is
/// started against the test window and must produce frames. The production set must; the others are reported.
#[test]
fn hw_presentmon_mitigation_measurement() {
    if !in_performance_log_users() {
        eprintln!("skipped: not in Performance Log Users");
        return;
    }
    let base = perfy_win::helper::mitigation_policy(perfy_win::helper::Optional::default());
    let production = child::mitigation_policy();
    let sets: [(&str, [u64; 2]); 4] = [
        ("helper set", base),
        (
            "helper set + prohibit dynamic code",
            [base[0] | policy::PROHIBIT_DYNAMIC_CODE, base[1]],
        ),
        (
            "production (+ dynamic code prohibited, Microsoft-signed DLLs only)",
            production,
        ),
        (
            "production + Win32k system calls disabled",
            [
                production[0] | policy::WIN32K_SYSTEM_CALL_DISABLE,
                production[1],
            ],
        ),
    ];
    let mut results = Vec::new();
    for (name, set) in sets {
        let started = Instant::now();
        let ok = capture(set, 3).is_some_and(|(_, r, _, _)| !r.rows.is_empty());
        eprintln!(
            "{name}: {} ({:.1} s)",
            if ok { "frames" } else { "no frames" },
            started.elapsed().as_secs_f64()
        );
        results.push((name, ok));
    }
    assert!(results[0].1 && results[1].1 && results[2].1, "{results:?}");
}

/// The collector starts PresentMon from a process that runs under its own mitigations (Microsoft-signed images
/// only, no dynamic code, ...): the Authenticode check and the start work there too. nextest runs each test in
/// its own process, so the mitigations stay in this test.
#[test]
fn hw_presentmon_starts_from_a_process_under_the_collector_mitigations() {
    if !in_performance_log_users() {
        eprintln!("skipped: not in Performance Log Users");
        return;
    }

    // The mitigations are applied once the test window runs: a binary-signature policy set in this process is
    // passed on to the processes it creates without explicit mitigation words (the window's WPF then fails to
    // load the locally generated .NET native images, measured); PresentMon gets its own words at creation.
    let apply = || {
        perfy_win::process::apply_set(perfy_win::process::COLLECTOR_MITIGATIONS)
            .expect("the collector's mitigations");
    };
    let (_, report, _, _) =
        capture_after(child::mitigation_policy(), 5, &apply).expect("PresentMon ran");
    assert!(!report.rows.is_empty(), "{:?}", report.totals);
}

/// Session reclaim (sensors.md §8, SG4-04, SG4-F05): a child killed without its session stop (a crash) leaves
/// the ETW session running; the supervisor's next start stops it by name before any child runs, then captures;
/// the supervisor's stop ends the new session by its name. Only the test's own `perfy-test-...` session is touched.
#[test]
fn hw_presentmon_a_session_left_by_a_crash_is_reclaimed() {
    if !in_performance_log_users() {
        eprintln!("skipped: not in Performance Log Users");
        return;
    }
    let dir = TestDir::new("presentmon-reclaim");
    let mut window = test_window(&dir, 30);
    std::thread::sleep(Duration::from_secs(4));
    let session = session();
    let mut launcher = ToolLauncher {
        exe: text(&tool()),
        session: session.clone(),
        policy: child::mitigation_policy(),
    };
    // A crash: the job is terminated, the session is not stopped.
    let crashed = launcher.launch(window.id()).expect("first start");
    let end = Instant::now() + Duration::from_secs(10);
    while !perfy_win::etw::session_exists(&session).expect("query") {
        assert!(Instant::now() < end, "the session never started");
        std::thread::sleep(Duration::from_millis(100));
    }
    crashed.job.terminate(1).expect("terminate");
    assert!(crashed.process.wait(5_000).expect("wait").is_some());
    drop(crashed);
    assert!(
        perfy_win::etw::session_exists(&session).expect("query"),
        "an ETW session outlives its killed controller"
    );
    // SG4-F05: the supervisor's start stops the session left behind at once, before any target is named (a
    // service restarted after a crash may never get a target); then it captures and the stop ends the session.
    let t =
        FrameTiming::start(Box::new(launcher), snapshot_check(), Limits::default()).expect("start");
    assert!(
        !perfy_win::etw::session_exists(&session).expect("query"),
        "the start stopped the session left by the crash"
    );
    let notes = t.take_notes();
    assert!(
        matches!(notes.as_slice(), [perfy_collect::frametiming::supervisor::Note::Problem(text)] if text.contains("stopped the ETW session")),
        "{notes:?}"
    );
    t.set_target(Some(target_of(window.id())));
    let end = Instant::now() + Duration::from_secs(15);
    let mut rows = 0;
    while rows < 60 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(500));
        rows += t.take().rows.len();
    }
    t.stop();
    let _ = window.kill();
    let _ = window.wait();
    assert!(rows >= 60, "{rows} rows after the reclaim");
    assert!(
        !perfy_win::etw::session_exists(&session).expect("query"),
        "the stop ended the reclaimed session"
    );
}
