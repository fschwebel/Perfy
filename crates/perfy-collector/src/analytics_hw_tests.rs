//! The frame-timing target on this machine (M8.16, tier `hw`, non-elevated; `cargo nextest run --profile hw`):
//! a window that drives the 3D engine, in the foreground, is detected from the process provider's per-process
//! GPU use and named the PresentMon target by the collector's path (foreground row, stored form, mapper, rule,
//! debounce), without any configuration.
//!
//! Three parts: detection (the window's per-process 3D use reaches the GAME rule's 0.30), naming (with the window
//! as the stored foreground, it and nothing else is named once debounced) and in front (with Windows' real
//! foreground window of each second). Needs an unlocked session; the in-front part also needs the window to get
//! the foreground, which Windows refuses to a new window while the user is active elsewhere (the foreground lock)
//! and which did not happen with the display off either: that part is then skipped with its reason. The agent's
//! report of the window (PID, CreateTime, image name; M8.18) names its row in every second.

use super::*;
use perfy_analyze::mapper::Mapper;
use perfy_analyze::workload::GAME_MIN_3D;
use perfy_collect::frametiming::targeting::Targeting;
use perfy_collect::provider::{FrameWriter, Provider, ProviderError, TickCtx};
use perfy_collect::providers::process::ProcessProvider;
use perfy_model::time::QpcInstant;
use perfy_testkit::TestDir;

/// A WPF window of 2560x1440 with six rotating gradients under a Gaussian blur of radius 400: about 40 % of the
/// RX 9070's 3D engine at 60 Hz (measured while writing this test; 33-38 % with smaller loads). ASCII only:
/// Windows PowerShell 5.1 reads a file without a byte-order mark as ANSI.
const WINDOW_SCRIPT: &str = r#"param([int]$Seconds = 14)
Add-Type -AssemblyName PresentationFramework
$items = ''
for ($i = 0; $i -lt 6; $i++) {
    $items += '<Rectangle Width="2560" Height="1440"><Rectangle.Fill><LinearGradientBrush StartPoint="0,0" EndPoint="1,1"><GradientStop Color="Red" Offset="0"/><GradientStop Color="Blue" Offset="0.5"/><GradientStop Color="Lime" Offset="1"/></LinearGradientBrush></Rectangle.Fill><Rectangle.Effect><BlurEffect Radius="400" KernelType="Gaussian" RenderingBias="Quality"/></Rectangle.Effect><Rectangle.RenderTransform><RotateTransform CenterX="1280" CenterY="720"/></Rectangle.RenderTransform><Rectangle.Triggers><EventTrigger RoutedEvent="Loaded"><BeginStoryboard><Storyboard RepeatBehavior="Forever"><DoubleAnimation Storyboard.TargetProperty="RenderTransform.Angle" From="0" To="360" Duration="0:0:' + (3 + $i) + '"/></Storyboard></BeginStoryboard></EventTrigger></Rectangle.Triggers></Rectangle>'
}
$x = '<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Title="perfy-test-3d" Width="2560" Height="1440" Background="Black" Topmost="True" WindowStartupLocation="CenterScreen"><Grid>' + $items + '</Grid></Window>'
$w = [Windows.Markup.XamlReader]::Parse($x)
$w.Add_ContentRendered({ [void]$w.Activate() })
$t = New-Object Windows.Threading.DispatcherTimer
$t.Interval = [TimeSpan]::FromSeconds($Seconds)
$t.Add_Tick({ $w.Close() })
$t.Start()
[void]$w.ShowDialog()
"#;

/// Seconds sampled after the provider's baseline.
const SAMPLED: usize = 10;

/// 2026-10-04T00:00:00Z, the first sampled tick.
const T0: i64 = 1_791_072_000;

struct Sampled {
    t: Timestamp,
    tick: ProcessTick,
    /// The window's 3D use this second, if it has a row.
    util_3d: Option<f64>,
    window_in_front: bool,
    /// The process of Windows' foreground window this second.
    foreground_pid: Option<u32>,
}

#[test]
fn hw_a_3d_window_in_the_foreground_is_named_the_frame_target() {
    if perfy_win::window::foreground_process_id().is_none() {
        eprintln!(
            "skipped: no foreground window (the session is locked or has no interactive desktop)"
        );
        return;
    }
    let mut provider = match ProcessProvider::new() {
        Ok(p) => p,
        Err(ProviderError::Unavailable { reason, detail }) => {
            eprintln!("skipped: the process provider is unavailable here ({reason:?}: {detail})");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let dir = TestDir::new("hw-3d-window");
    let script = dir.join("window.ps1");
    std::fs::write(&script, WINDOW_SCRIPT.replace('\n', "\r\n")).expect("script");
    let root = perfy_win::oscheck::system_root().expect("Windows folder");
    let mut child = std::process::Command::new(format!(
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
    .expect("test window");
    let pid = u64::from(child.id());
    // Let the window load, then sample at 1 Hz like the fast lane (the first sample is the GPU baseline).
    std::thread::sleep(std::time::Duration::from_secs(3));
    let mut seconds: Vec<Sampled> = Vec::new();
    let mut out = FrameWriter::new();
    for s in 0..=SAMPLED {
        out.clear();
        let ctx = TickCtx {
            tick: Timestamp::from_secs(T0 + s as i64),
            qpc: QpcInstant(0),
            qpc_frequency: 10_000_000,
        };
        provider.sample(&ctx, &mut out).expect("sample");
        let foreground_pid = perfy_win::window::foreground_process_id();
        let window_in_front = foreground_pid == u32::try_from(pid).ok();
        let tick = out.take_processes().expect("process rows");
        let util_3d = tick
            .rows
            .iter()
            .find(|r| r.pid == pid)
            .and_then(|r| r.gpu)
            .map(|g| g.util_3d);
        if s > 0 {
            seconds.push(Sampled {
                t: ctx.tick,
                tick,
                util_3d,
                window_in_front,
                foreground_pid,
            });
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let _ = child.kill();
    let _ = child.wait();

    let best = seconds
        .iter()
        .filter_map(|s| s.util_3d)
        .fold(0.0f64, f64::max);
    let rendered: Vec<String> = seconds
        .iter()
        .map(|s| s.util_3d.map_or("-".to_owned(), |u| format!("{u:.3}")))
        .collect();
    eprintln!("the window's 3D use per second: {}", rendered.join(" "));
    if best < 0.05 {
        eprintln!(
            "skipped: the window did not render (the session is locked, or the GPU is not used)"
        );
        return;
    }
    let window = seconds
        .iter()
        .find_map(|s| s.tick.rows.iter().find(|r| r.pid == pid))
        .map(|r| (r.key(), r.image.clone(), r.session))
        .expect("the window has process rows");
    let (window_key, image, window_session) = window;
    // M8.19: the window runs in this test's own session, the session its agent would report from.
    let own_session = perfy_win::nt::processes()
        .expect("snapshot")
        .into_iter()
        .find(|p| p.info.pid == u64::from(std::process::id()))
        .map(|p| p.info.session_id);
    assert_eq!(window_session, own_session, "the window's session");
    let target = Some(Target {
        pid: u32::try_from(window_key.0).expect("pid"),
        create_time: window_key.1,
        session: window_session.expect("the window's session"),
    });
    // Detection: the per-process 3D use of the provider reaches the GAME rule's threshold.
    assert!(
        best >= GAME_MIN_3D,
        "the window drives the 3D engine at {best:.3} at most, below the GAME rule's {GAME_MIN_3D}"
    );

    // The collector's path for a foreground key per second: the foreground row, the stored form, the mapper, the
    // target rule (no configuration) and the 2 s debounce.
    let inv = perfy_analyze::Inventory::reference_machine();
    let cfg = ClassifierConfig::default();
    let name = |foreground: &dyn Fn(&Sampled) -> Option<(u64, i64)>| -> Vec<Option<Target>> {
        let mut mapper = Mapper::new(perfy_analyze::mapper::Layout::default());
        let mut targeting = Targeting::new();
        seconds
            .iter()
            .map(|s| {
                let mut tick = s.tick.clone();
                tick.foreground = foreground(s);
                let stored = stored_second(&tick);
                let input = mapper.second(s.t, &[], Some(&stored));
                targeting.observe(frame_target(&input, &inv, &cfg).map(|k| Target {
                    pid: k.pid,
                    create_time: k.create_time,
                    session: window_session.unwrap_or(0),
                }))
            })
            .collect()
    };

    // Naming: with the window as the foreground, it is named the target from the second second on, and nothing
    // else is.
    let as_foreground = name(&|_| Some(window_key));
    eprintln!("named with the window as the foreground: {as_foreground:?}");
    assert!(
        as_foreground.iter().skip(1).all(|t| *t == target),
        "the window is named once debounced: {as_foreground:?}"
    );

    // In front: the real foreground of each second (Windows' foreground window), resolved to its row.
    let in_front = seconds.iter().filter(|s| s.window_in_front).count();
    // The debounce names a target after 2 s in a row, so the in-front part needs the window in front that long.
    let longest_in_front = seconds
        .iter()
        .scan(0usize, |run, s| {
            *run = if s.window_in_front { *run + 1 } else { 0 };
            Some(*run)
        })
        .max()
        .unwrap_or(0);
    if longest_in_front < 2 {
        eprintln!(
            "skipped, the in-front part: the window was in front {in_front} s, never 2 s in a row (Windows' \
             foreground lock while the user is active, the display off, or the user took the focus back)"
        );
    } else {
        let real = name(&|s| {
            let fg = u64::from(s.foreground_pid?);
            s.tick.rows.iter().find(|r| r.pid == fg).map(|r| r.key())
        });
        eprintln!("named with the real foreground ({in_front} s in front): {real:?}");
        assert!(
            real.contains(&target),
            "the window in front is named: {real:?}"
        );
        assert!(
            real.iter().all(|t| t.is_none() || *t == target),
            "only the window is named: {real:?}"
        );
    }

    // M8.18, M8.19: the agent's report (PID, CreateTime, image name, from the window's session) names the
    // window in every second it has a row, whatever other instance of its image uses more CPU.
    let report = crate::agent_hub::ForegroundReport {
        session: window_session.expect("session"),
        pid: u32::try_from(window_key.0).expect("pid"),
        create_time: window_key.1,
        image: image.to_string(),
    };
    for s in &seconds {
        if s.tick.rows.iter().any(|r| r.key() == window_key) {
            assert_eq!(check_foreground(&s.tick, &report), Ok(window_key));
        }
    }
}
