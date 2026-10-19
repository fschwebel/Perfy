//! BC-67 (SG2 B1-F02): a client that reads slowly cannot delay the host's final flush or its stop. The test
//! runs the console host's stop path in process with an injected [`Layout::stop_wait`], a provider of 4000
//! series (about 48 KB of pushes per second against the pipe's 64 KiB buffer), and a subscriber that reads
//! one push every 4 s (each read takes at most 64 KiB, so no write reaches the 5 s write timeout, and the
//! session falls further behind every second). Before the fix the final flush came about 6 s after the stop
//! request here (16 s with twice the data rate), a delay that grows with how far the session has fallen behind.

use super::*;
use perfy_collect::provider::{Cadence, FrameWriter, ProviderError, TickCtx};
use perfy_ipc::client::{Client, ServerCheck};
use perfy_ipc::name::test_name;
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::units::{Resolution, Unit};
use perfy_testkit::TestDir;
use perfy_wire::ui::{ClientKind, Reply, Request, SeriesSelection};
use std::sync::Mutex;

/// Series of the provider: about 48 KB per second.
const WIDE: usize = 4000;
/// The service's preshutdown time (`perfy_win::service::WAIT_HINT_MS`).
const PRESHUTDOWN: Duration = Duration::from_secs(10);

struct Wide(&'static str);

impl Provider for Wide {
    fn source(&self) -> &str {
        self.0
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        (0..WIDE)
            .filter_map(|i| {
                Some(SeriesDesc {
                    key: SeriesKey {
                        metric: MetricName::new(&format!("test.wide.s{i}")).ok()?,
                        entity: EntityKey::system(),
                        source: SourceName::new(self.0).ok()?,
                    },
                    unit: Unit::Count,
                    kind: SeriesKind::Gauge,
                    resolution: Resolution::new(1.0)?,
                    counter_bits: None,
                })
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let secs = ctx.tick.micros().div_euclid(1_000_000);
        for i in 0..WIDE {
            out.put(i, (secs + i as i64) as f64);
        }
        Ok(())
    }
}

/// Standard output with the time each line was completed.
struct TimedLines {
    lines: Arc<Mutex<Vec<(Instant, String)>>>,
    partial: Vec<u8>,
}

impl Write for TimedLines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.partial.extend_from_slice(buf);
        while let Some(end) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=end).collect();
            self.lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((Instant::now(), String::from_utf8_lossy(&line).into_owned()));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn connect(name: &str) -> Client {
    let started = Instant::now();
    loop {
        match Client::connect(
            name,
            &ServerCheck::console_host(),
            ClientKind::Cli,
            Duration::from_secs(5),
        ) {
            Ok(c) => return c,
            Err(e) if started.elapsed() > Duration::from_secs(20) => panic!("no pipe: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[test]
fn os_a_slow_subscriber_does_not_delay_the_flush_or_the_stop() {
    let dir = TestDir::new("host-slow-subscriber");
    let name = test_name();
    let args = ConsoleArgs {
        data_dir: dir.join("data"),
        pipe: Some(name.clone()),
        broker_pipe: None,
        source: crate::cli::Source::None,
        interval_s: 3600,
        duration_s: Some(120),
        record: None,
        capture: crate::capture::CaptureArgs::default(),
        frame_target: None,
    };
    let mut layout = Layout::console();
    layout.stop_wait = Duration::from_secs(1);
    let stop_wait = layout.stop_wait;
    let lines = Arc::new(Mutex::new(Vec::new()));
    let (send, commands) = mpsc::channel();
    let host = {
        let lines = Arc::clone(&lines);
        std::thread::spawn(move || {
            let mut out = TimedLines {
                lines,
                partial: Vec::new(),
            };
            run_with(
                &layout,
                &args,
                vec![Box::new(Wide("wide"))],
                &|| false,
                &commands,
                &mut out,
                &crate::logging::null(),
            )
        })
    };
    // The runtime runs once the banner is printed (registering the series takes a few seconds).
    let started = Instant::now();
    while !lines
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|(_, l)| l.contains("console host: data directory"))
    {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the host did not start"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut c = connect(&name);
    let Ok(Reply::Subscribed { .. }) = c.request(
        Request::Subscribe(SeriesSelection::All),
        Duration::from_secs(5),
    ) else {
        panic!("not subscribed");
    };
    let reader = std::thread::spawn(move || {
        let mut pushes = 0u32;
        let until = Instant::now() + Duration::from_secs(90);
        while Instant::now() < until {
            match c.next_push(Duration::from_secs(1)) {
                Ok(Some(_)) => {
                    pushes += 1;
                    std::thread::sleep(Duration::from_secs(4));
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
        pushes
    });
    // Long enough for the session to fall behind: frames arrive every second, the reader takes one per 4 s.
    std::thread::sleep(Duration::from_secs(12));
    let stop = Instant::now();
    send.send(HostCommand::Stop).expect("stop");
    let result = host.join().expect("host thread");
    let returned = stop.elapsed();
    result.expect("the host stops cleanly");
    let lines = lines
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let (flushed, line) = lines
        .iter()
        .find(|(_, l)| l.starts_with("stopped (stop requested)"))
        .unwrap_or_else(|| panic!("no stop line: {lines:?}"));
    assert!(line.contains("the final stage row holds"), "{line}");
    let flush = flushed.saturating_duration_since(stop);
    let timeline: Vec<String> = lines
        .iter()
        .map(|(t, l)| format!("{:?} {}", t.saturating_duration_since(stop), l.trim_end()))
        .collect();
    assert!(
        flush < Duration::from_secs(3),
        "the final flush came {flush:?} after the stop request: {timeline:#?}"
    );
    assert!(
        returned < flush + stop_wait + Duration::from_secs(1) && returned < PRESHUTDOWN,
        "the host returned {returned:?} after the stop request (flush at {flush:?})"
    );
    assert!(reader.join().expect("reader") >= 1, "the reader got pushes");
}
