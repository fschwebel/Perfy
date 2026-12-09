//! M9.6: the supervisor loop for the PawnIO source, with real helper processes (this test binary running the
//! ignored [`fake_pawnio_helper`] in a job, with the PawnIO launch's mitigation words) and a scripted machine
//! whose source is `pawnio`. Kept apart from `supervisor_tests.rs`, which covers the loop for `rmsdk`.

use super::*;
use crate::broker::hub::Item;
use crate::broker::settings::MemoryStore;
use perfy_wire::broker::{BoardGroup, BoardSample, COMMAND_LEN};
use std::sync::Mutex;

const FAST: Timings = Timings {
    init_timeout: Duration::from_secs(20),
    heartbeat: Duration::from_millis(1500),
    stop_wait: Duration::from_secs(5),
    recheck: Duration::from_millis(100),
    config_retry: Duration::from_millis(300),
    backoff_base: Duration::from_millis(50),
    backoff_max: Duration::from_millis(200),
    crash_loop_retry: Duration::from_millis(400),
    crash_loop_after: 3,
    stable_run: Duration::from_secs(60),
    settle_interval: Duration::from_millis(50),
    settle_cap: Duration::from_secs(2),
    // DEC-259: two equal snapshots end the first start's phase too, as before; the quiet tests set their own.
    first_quiet: Duration::ZERO,
    // RS-3: an hour, so that only the idle tests idle.
    idle_after: Duration::from_secs(3600),
    listener_check: Duration::from_millis(50),
    evidence: perfy_model::rmsdk::Evidence::PRODUCTION,
};

/// A machine of the PawnIO source: configured, pre-flight passes, empty snapshots, events kept.
struct PawnioMachine {
    store: MemoryStore,
    infos: Arc<Mutex<Vec<String>>>,
    /// `pawnio`, or `rmsdk` for a second supervisor on the same hub.
    source: Source,
}

impl Machine for PawnioMachine {
    fn sdk_dir(&mut self) -> Result<Option<String>, String> {
        Ok(Some(r"C:\PerfyFakePawnIO".to_owned()))
    }
    fn preflight(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn switch(&mut self) -> Result<VendorMode, String> {
        Ok(VendorMode::Auto)
    }
    fn snapshot(&mut self) -> Snapshot {
        Snapshot::empty()
    }
    fn store(&mut self) -> &mut dyn DisabledStore {
        &mut self.store
    }
    fn error_event(&mut self, text: &str) {
        self.infos.lock().unwrap().push(text.to_owned());
    }
    fn info_event(&mut self, text: &str) {
        self.infos.lock().unwrap().push(text.to_owned());
    }
    /// Kept apart from the state events, as the event ids are: with the id 4 in front.
    fn chip_ids_event(&mut self, text: &str) {
        self.infos.lock().unwrap().push(format!("#4 {text}"));
    }
    /// The held-bus events, with the id 5 in front.
    fn bus_held_event(&mut self, text: &str) {
        self.infos.lock().unwrap().push(format!("#5 {text}"));
    }
    fn source(&self) -> Source {
        self.source
    }
}

fn launch(mode: &str) -> Launch {
    launch_test("broker::supervisor::pawnio_tests::fake_pawnio_helper", mode)
}

/// The launch of the ignored helper-process test `test` of this binary, with `PERFY_T_PAWNIO` set to `mode`.
fn launch_test(test: &str, mode: &str) -> Launch {
    let root = std::env::var("SystemRoot").unwrap();
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    Launch {
        exe: exe.strip_prefix("\\\\?\\").unwrap_or(exe).to_owned(),
        args: ["--exact", test, "--ignored"].map(str::to_owned).to_vec(),
        cwd: format!("{root}\\System32"),
        env: vec![
            ("SystemRoot".to_owned(), root.clone()),
            ("PATH".to_owned(), format!("{root}\\System32;{root}")),
            ("PERFY_T_PAWNIO".to_owned(), mode.to_owned()),
        ],
        // The PawnIO launch's words without the Win32k disable: this test binary imports user32.
        policy: perfy_win::helper::mitigation_policy(perfy_win::helper::Optional {
            prohibit_dynamic_code: true,
            win32k_disable: false,
        }),
        cpu_percent: 50,
        pipe_sddl: {
            let me = perfy_win::token::process_user_sid().unwrap();
            format!("O:{me}D:P(A;;FA;;;{me})")
        },
        fallback_exe: None,
    }
}

fn start(mode: &str) -> (Supervisor, Arc<Hub>, Arc<Mutex<Vec<String>>>) {
    start_launch(launch(mode))
}

fn start_launch(launch: Launch) -> (Supervisor, Arc<Hub>, Arc<Mutex<Vec<String>>>) {
    let hub = Arc::new(Hub::default());
    let infos = Arc::new(Mutex::new(Vec::new()));
    let m = PawnioMachine {
        store: MemoryStore::default(),
        infos: Arc::clone(&infos),
        source: Source::Pawnio,
    };
    let s = Supervisor::start(Box::new(m), launch, Arc::clone(&hub), FAST, true).unwrap();
    (s, hub, infos)
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The PawnIO helper's statuses are published under `pawnio`, its board samples reach the subscribers after the
/// side-effect check, and its events carry the source's name.
#[test]
fn the_pawnio_source_publishes_its_statuses_and_board_samples() {
    let (s, hub, infos) = start("ok");
    let (_, rx) = hub.subscribe();
    wait_until("Running", || {
        hub.current(Source::Pawnio)
            .is_some_and(|st| st.state == State::Running)
    });
    let end = Instant::now() + Duration::from_secs(20);
    let board = loop {
        assert!(Instant::now() < end, "no board sample");
        if let Ok(Item::Board(_, b)) = rx.recv_timeout(Duration::from_millis(100)) {
            break b;
        }
    };
    assert_eq!(board.group, BoardGroup::CpuTemperature);
    assert_eq!(board.get(0), Some(48.5));
    assert_eq!(
        hub.current(Source::Rmsdk),
        None,
        "nothing published for rmsdk"
    );
    s.stop();
    let infos = infos.lock().unwrap();
    assert!(
        infos
            .iter()
            .any(|t| t.starts_with("pawnio: Running after a passed side-effect check")),
        "{infos:?}"
    );
}

/// HRS-5: the helper's chip IDs line (a `Running` status after its start's) is written once as the event
/// `pawnio: Super I/O chip IDs ...` of its own id (4), not as a state event and not published: the newest state
/// event and the published status stay the verified start's `Running`, which the staged checks read.
#[test]
fn the_chip_ids_line_is_one_event_of_its_own_and_no_state() {
    let (s, hub, infos) = start("chip-ids");
    let (_, rx) = hub.subscribe();
    // The helper sends a second line of another shape (a malformed one) after the first, then board samples: a
    // sample read means the malformed line was handled. It is a plain `Running` status, with no event.
    let mut boards = 0;
    let end = Instant::now() + Duration::from_secs(20);
    while boards < 2 {
        assert!(Instant::now() < end, "no board sample after the lines");
        if let Ok(Item::Board(..)) = rx.recv_timeout(Duration::from_millis(100)) {
            boards += 1;
        }
    }
    let current = hub.current(Source::Pawnio).map(|st| (st.state, st.detail));
    s.stop();
    let infos = infos.lock().unwrap();
    assert_eq!(
        infos
            .iter()
            .filter(|t| t.contains("chip IDs"))
            .collect::<Vec<_>>(),
        ["#4 pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none"],
        "{infos:?}"
    );
    assert_eq!(
        current,
        Some((State::Running, String::new())),
        "no chip IDs text is published as the status"
    );
    assert!(
        infos
            .iter()
            .any(|t| t.starts_with("pawnio: Running after a passed side-effect check")),
        "the verified start's event stays: {infos:?}"
    );
}

/// R429-F01: a re-detection that reads the same words as the last line written adds no event; words that differ
/// give one, also when they return to an earlier line (A, A, B, B, A gives A, B, A).
#[test]
fn a_chip_ids_line_equal_to_the_last_one_written_is_not_written_again() {
    let (s, hub, infos) = start("chip-ids-repeat");
    let (_, rx) = hub.subscribe();
    let mut boards = 0;
    let end = Instant::now() + Duration::from_secs(40);
    while boards < 2 {
        assert!(Instant::now() < end, "no board sample after the lines");
        if let Ok(Item::Board(..)) = rx.recv_timeout(Duration::from_millis(100)) {
            boards += 1;
        }
    }
    s.stop();
    let infos = infos.lock().unwrap();
    let written: Vec<&str> = infos
        .iter()
        .filter(|t| t.contains("chip IDs"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        written,
        [
            "#4 pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none",
            "#4 pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=-",
            "#4 pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none",
        ]
    );
}

/// R429-F02: the chip IDs budget is 30 events an hour and silent past it, apart from the state events' budgets:
/// 40 different lines give 30 events, and the state event of the verified start is still written.
#[test]
fn the_chip_ids_budget_is_30_an_hour_and_leaves_the_state_events_alone() {
    let (s, hub, infos) = start("chip-ids-many");
    let (_, rx) = hub.subscribe();
    let mut boards = 0;
    let end = Instant::now() + Duration::from_secs(40);
    while boards < 2 {
        assert!(Instant::now() < end, "no board sample after the lines");
        if let Ok(Item::Board(..)) = rx.recv_timeout(Duration::from_millis(100)) {
            boards += 1;
        }
    }
    s.stop();
    let infos = infos.lock().unwrap();
    assert_eq!(
        infos.iter().filter(|t| t.starts_with("#4 ")).count(),
        usize::try_from(crate::broker::notice::Budget::PER_HOUR).unwrap(),
        "{infos:?}"
    );
    assert!(
        infos
            .iter()
            .any(|t| t.starts_with("pawnio: Running after a passed side-effect check"))
    );
}

/// Waits for two board samples of the helper (sent after its status lines, so those were handled).
fn two_board_samples(rx: &std::sync::mpsc::Receiver<Item>, within: Duration) {
    let mut boards = 0;
    let end = Instant::now() + within;
    while boards < 2 {
        assert!(Instant::now() < end, "no board sample after the lines");
        if let Ok(Item::Board(..)) = rx.recv_timeout(Duration::from_millis(100)) {
            boards += 1;
        }
    }
}

/// The events written from the verified start's on.
fn from_the_verified_start(infos: &[String]) -> Vec<String> {
    let start = infos
        .iter()
        .position(|t| t.starts_with("pawnio: Running after a passed side-effect check"))
        .unwrap_or_else(|| panic!("no verified start in {infos:?}"));
    infos[start..].to_vec()
}

/// Item 473 (R452-F3): the helper's line that names a held bus (a `Running` status sent while it samples) is written
/// as the event `pawnio: the <bus> is held after ...` of its own id (5), with the bus's devices and the error the line
/// carries, and it is swallowed, not relayed: sent while the source is Unavailable, it leaves it Unavailable (no
/// `pawnio: Running` state event between). A line equal to the last one written adds no event and a line of another
/// bus does. Review of items 472 and 473, R-4: a held-shaped line with nothing after the mark or with a code is not
/// one: it is relayed as a plain `Running` (each writes the state event `pawnio: Running` after the Unavailable before
/// it) and writes no held-bus event (a reason on a `Running` status cannot cross the wire: that guard is tested
/// directly, `a_held_bus_line_is_taken_only_from_pawnio_without_a_reason_or_code`).
#[test]
fn a_held_bus_line_is_one_event_of_its_own_and_no_state() {
    let (s, hub, infos) = start("held");
    let (_, rx) = hub.subscribe();
    two_board_samples(&rx, Duration::from_secs(20));
    let current = hub.current(Source::Pawnio).map(|st| (st.state, st.detail));
    s.stop();
    let infos = infos.lock().unwrap();
    let after = "is held after 5 failed cycles in a row, until the next start or resume";
    let written = from_the_verified_start(&infos);
    assert_eq!(
        written.get(..7).unwrap_or_else(|| panic!("{written:?}")),
        [
            "pawnio: Running after a passed side-effect check (fake)".to_owned(),
            "pawnio: Unavailable (Transient): before the lines".to_owned(),
            format!(
                "#5 pawnio: the ISA bus (Super I/O) {after}: ReadConfigWord(ChipId) failed: HRESULT 0x8007001F"
            ),
            format!(
                "#5 pawnio: the SMBus (DIMM temperatures) {after}: SmbusIdentity failed: HRESULT 0x8007001F"
            ),
            "pawnio: Running".to_owned(),
            "pawnio: Unavailable (Transient): a line with a code next".to_owned(),
            "pawnio: Running".to_owned(),
        ],
        "{infos:?}"
    );
    assert_eq!(
        infos.iter().filter(|t| t.starts_with("#5 ")).count(),
        2,
        "{infos:?}"
    );
    assert_eq!(
        current,
        Some((State::Running, String::new())),
        "no held-bus text is published as the status"
    );
}

/// Review of items 472 and 473, R-1: a `Resume` ends the helper's holds, so the same bus held again with the same
/// error after it is a new fact and writes a second event (the line is compared with the last one written since the
/// helper last started or was told to `Resume`). Failed before the fix: the last line was kept for the broker's run,
/// and the hold after the `Resume` wrote nothing.
#[test]
fn the_same_hold_after_a_resume_writes_a_second_event() {
    let (s, _hub, infos) = start("held-resume");
    let held = || {
        infos
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.starts_with("#5 "))
            .cloned()
            .collect::<Vec<String>>()
    };
    wait_until("the first held-bus event", || held().len() == 1);
    s.resume();
    let end = Instant::now() + Duration::from_secs(30);
    while held().len() < 2 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let events = held();
    s.stop();
    assert_eq!(events.len(), 2, "{:?}", infos.lock().unwrap());
    assert_eq!(
        events.first(),
        events.get(1),
        "the same line, written again"
    );
}

/// Review of items 472 and 473, R-4: a held-shaped line from the Ryzen Master helper's source is not one: it is
/// relayed as a plain `Running` (the state event `rmsdk: Running` after the Unavailable before it) and writes no
/// held-bus event.
#[test]
fn a_held_shaped_line_of_the_rmsdk_source_writes_no_event() {
    let hub = Arc::new(Hub::default());
    let infos = Arc::new(Mutex::new(Vec::new()));
    let machine = PawnioMachine {
        store: MemoryStore::default(),
        infos: Arc::clone(&infos),
        source: Source::Rmsdk,
    };
    // The Ryzen Master supervisor appends its own arguments (item 304); after `--` libtest takes them as filters.
    let mut launch = launch("held-rmsdk");
    launch.args.push("--".to_owned());
    let s = Supervisor::start(Box::new(machine), launch, Arc::clone(&hub), FAST, true).unwrap();
    wait_until("the status after the line", || {
        hub.current(Source::Rmsdk)
            .is_some_and(|st| st.detail == "after the line")
    });
    s.stop();
    let infos = infos.lock().unwrap();
    assert!(!infos.iter().any(|t| t.starts_with("#5 ")), "{infos:?}");
    let before = infos
        .iter()
        .position(|t| t == "rmsdk: Unavailable (Transient): before the line")
        .unwrap_or_else(|| panic!("{infos:?}"));
    assert_eq!(
        infos.get(before + 1).map(String::as_str),
        Some("rmsdk: Running"),
        "relayed as a plain Running: {infos:?}"
    );
}

/// Item 473: the held-bus budget is 30 events an hour and silent past it, apart from the other budgets: 40 different
/// lines give 30 events, and the state event of the verified start is still written.
#[test]
fn the_held_bus_budget_is_30_an_hour_and_leaves_the_state_events_alone() {
    let (s, hub, infos) = start("held-many");
    let (_, rx) = hub.subscribe();
    two_board_samples(&rx, Duration::from_secs(40));
    s.stop();
    let infos = infos.lock().unwrap();
    assert_eq!(
        infos.iter().filter(|t| t.starts_with("#5 ")).count(),
        usize::try_from(crate::broker::notice::Budget::PER_HOUR).unwrap(),
        "{infos:?}"
    );
    assert!(
        infos
            .iter()
            .any(|t| t.starts_with("pawnio: Running after a passed side-effect check"))
    );
}

/// M9.17: the helper's Starting detail (its devices line) is published, so the console host prints it before
/// Running.
#[test]
fn the_pawnio_helper_devices_line_is_published_while_starting() {
    let (s, hub, _) = start("devices");
    wait_until("the devices line", || {
        hub.current(Source::Pawnio).is_some_and(|st| {
            st.state == State::Starting && st.detail == "devices io=D592@0A20 ccd=2 dimm=51,53"
        })
    });
    s.stop();
}

/// BC-293: after the settle of the first start, the console host prints the helper's devices line although the
/// helper sends Running right after it (as `pawnio_helper` `start` does), and again after a resume. The staged
/// PawnIO batch of 2026-10-09 lost it: the console printed the hub's current status every 100 ms.
#[test]
fn the_console_prints_the_devices_line_after_the_settle_and_after_a_resume() {
    let (s, hub, _) = start("start-sequence");
    let mut feed = crate::broker::host::ConsoleFeed::new(Arc::clone(&hub));
    let mut lines: Vec<String> = Vec::new();
    let mut read_until = |what: &str, n: usize| {
        let end = Instant::now() + Duration::from_secs(30);
        while lines
            .iter()
            .filter(|l| l.as_str() == "pawnio: Running ")
            .count()
            < n
        {
            assert!(Instant::now() < end, "{what}: {lines:?}");
            lines.extend(feed.lines(Instant::now()));
            std::thread::sleep(Duration::from_millis(100));
        }
        lines.clone()
    };
    let devices = "pawnio: Starting devices io=D592@0A20 ccd=2 dimm=51,53";
    let first = read_until("the first Running", 1);
    let at = |t: &str| {
        first
            .iter()
            .position(|x| x == t)
            .unwrap_or_else(|| panic!("no {t:?} in {first:?}"))
    };
    let settle = at("pawnio: Starting waiting for the services to settle after the broker started");
    assert!(settle < at(devices), "{first:?}");
    assert!(at(devices) < at("pawnio: Running "), "{first:?}");
    s.resume();
    let all = read_until("Running after the resume", 2);
    let again = &all[first.len()..];
    assert!(
        again.iter().any(|l| l == devices),
        "the devices line after the resume: {again:?}"
    );
    s.stop();
}

/// N3F-F01 (BC-2650), the review's regression test: the real PawnIO helper loop over the simulated Intel board whose
/// IntelMSR module lacks 0x64F (`pawnio_helper::tests::fake_intel_pawnio_helper`), after load's status, sends its
/// start back to back through the real channel. Its statuses fit the status bucket, so the source reaches `Running`
/// instead of a status flood (which the supervisor ends and restarts until `CrashLoop`).
#[test]
fn the_intel_helper_start_fits_the_status_burst() {
    let (s, hub, infos) = start_launch(launch_test(
        "broker::pawnio_helper::tests::fake_intel_pawnio_helper",
        "intel-no-64f",
    ));
    let flooded = || {
        infos
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.contains("faster than"))
    };
    wait_until("Running or a status flood", || {
        flooded()
            || hub
                .current(Source::Pawnio)
                .is_some_and(|st| st.state == State::Running)
    });
    let running = hub.current(Source::Pawnio).map(|st| st.state);
    s.stop();
    assert!(!flooded(), "{:?}", infos.lock().unwrap());
    assert_eq!(running, Some(State::Running));
}

/// A supervisor of the PawnIO source with `timings`, running the helper process of
/// `pawnio_helper::tests::fake_board_pawnio_helper` over the simulated board `board`, on a hub subscribed to before
/// the start, so the subscription receives every status published.
fn start_board(
    board: &str,
    timings: Timings,
) -> (
    Supervisor,
    Arc<Hub>,
    crate::broker::hub::Subscription,
    Arc<Mutex<Vec<String>>>,
) {
    let hub = Arc::new(Hub::default());
    let (_, rx) = hub.subscribe();
    let infos = Arc::new(Mutex::new(Vec::new()));
    let m = PawnioMachine {
        store: MemoryStore::default(),
        infos: Arc::clone(&infos),
        source: Source::Pawnio,
    };
    let launch = launch_test(
        "broker::pawnio_helper::tests::fake_board_pawnio_helper",
        board,
    );
    let s = Supervisor::start(Box::new(m), launch, Arc::clone(&hub), timings, true).unwrap();
    (s, hub, rx, infos)
}

/// Review R476a, R476-A1: the real helper loop over a simulated Intel board whose Super I/O is another chip has nothing
/// to read: its start ends with `Unavailable{NotSupported}` and the devices line, which the supervisor publishes as the
/// source's state with no failure counted (code 0) and no restart before its configuration wait (an hour here), and the
/// chip IDs line the helper sent first is written as its event, so the hardware report names the chip. Failed before:
/// the helper reported Running and then sent nothing, and the supervisor killed it as hung after its heartbeat and
/// restarted it with backoff into `CrashLoop`.
#[test]
fn a_helper_with_nothing_to_read_is_not_supported_and_not_restarted_as_a_crash() {
    let timings = Timings {
        config_retry: Duration::from_secs(3600),
        ..FAST
    };
    let (s, hub, rx, infos) = start_board("nothing", timings);
    wait_until("the helper's end", || {
        hub.current(Source::Pawnio)
            .is_some_and(|st| st.state == State::Unavailable)
    });
    // A restart as a crash comes within the backoff (50 ms), and a hang is judged within a heartbeat.
    std::thread::sleep(FAST.heartbeat * 2);
    let current = hub.current(Source::Pawnio);
    s.stop();
    let seen: Vec<Status> = rx
        .try_iter()
        .filter_map(|i| match i {
            Item::Status(Source::Pawnio, st) => Some(st),
            _ => None,
        })
        .collect();
    assert_eq!(
        current,
        Some(Status::new(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            0,
            "nothing to read: devices io=none ccd=none dimm=none"
        )),
        "{seen:?}"
    );
    let starts = seen
        .iter()
        .filter(|st| st.detail == "starting the helper")
        .count();
    assert_eq!(starts, 1, "{seen:?}");
    assert!(
        !seen.iter().any(|st| st.state == State::Running),
        "{seen:?}"
    );
    let infos = infos.lock().unwrap().clone();
    assert!(
        infos.contains(&"#4 pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none".to_owned()),
        "{infos:?}"
    );
    assert!(
        !infos
            .iter()
            .any(|t| t.contains("Hung") || t.contains("CrashLoop")),
        "{infos:?}"
    );
}

/// R476-A1: the real helper loop over a simulated AMD board whose only reading is the DIMMs (every 5 s) stays up past
/// four of the supervisor's production heartbeats (3 s): the state in force it sends again after its liveness interval
/// keeps it from being judged hung, the source stays Running and the DIMM samples are published. Failed before: killed
/// as hung 3 s after its Running, then restarted.
#[test]
fn a_helper_whose_only_reading_is_the_dimms_is_not_judged_hung() {
    let timings = Timings {
        heartbeat: Timings::PRODUCTION.heartbeat,
        ..FAST
    };
    let (s, hub, rx, infos) = start_board("dimms-only", timings);
    wait_until("Running", || {
        hub.current(Source::Pawnio)
            .is_some_and(|st| st.state == State::Running)
    });
    let end = Instant::now() + timings.heartbeat * 4;
    let mut dimms = 0;
    let mut seen = Vec::new();
    while Instant::now() < end {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Item::Board(_, b)) if b.group == BoardGroup::DimmTemperature => dimms += 1,
            Ok(Item::Status(Source::Pawnio, st)) => seen.push(st),
            _ => {}
        }
    }
    let current = hub.current(Source::Pawnio).map(|st| st.state);
    s.stop();
    assert_eq!(current, Some(State::Running), "{seen:?}");
    assert!(dimms >= 2, "{dimms} DIMM samples");
    let starts = seen
        .iter()
        .filter(|st| st.detail == "starting the helper")
        .count();
    assert_eq!(starts, 1, "{seen:?}");
    let infos = infos.lock().unwrap().clone();
    assert!(!infos.iter().any(|t| t.contains("Hung")), "{infos:?}");
}

/// A record of another source from the PawnIO helper kills it (a crash, retried with backoff).
#[test]
fn a_record_of_another_source_kills_the_pawnio_helper() {
    let (s, hub, _) = start("wrong-source");
    wait_until("the failure", || {
        hub.current(Source::Pawnio).is_some_and(|st| {
            st.state == State::Unavailable && st.detail.contains("out of sequence")
        })
    });
    s.stop();
}

fn send(channel: &mut perfy_win::helper::ChildChannel, seq: &mut u64, source: Source, body: Body) {
    let r = Record {
        source,
        seq: *seq,
        qpc: perfy_win::clock::qpc_now(),
        body,
    };
    *seq += 1;
    channel.send(&r.encode().unwrap()).unwrap();
}

/// Not a test on its own: the helper process of these tests. `PERFY_T_PAWNIO` selects what it does.
/// The fault battery (docs/dev/testing.md, "Fault battery"; AGENTS.md §15): one source's helper that crashes at
/// every start reaches `CrashLoop` while the other source's helper and the hub keep serving: board samples still
/// reach a subscriber and the PawnIO source stays Running.
#[test]
fn a_crash_looping_helper_leaves_the_other_source_and_the_hub_serving() {
    let hub = Arc::new(Hub::default());
    let infos = Arc::new(Mutex::new(Vec::new()));
    let machine = |source| PawnioMachine {
        store: MemoryStore::default(),
        infos: Arc::clone(&infos),
        source,
    };
    let pawnio = Supervisor::start(
        Box::new(machine(Source::Pawnio)),
        launch("ok"),
        Arc::clone(&hub),
        FAST,
        true,
    )
    .unwrap();
    let rmsdk = Supervisor::start(
        Box::new(machine(Source::Rmsdk)),
        launch("crash"),
        Arc::clone(&hub),
        FAST,
        true,
    )
    .unwrap();
    wait_until("rmsdk in a crash loop", || {
        hub.current(Source::Rmsdk)
            .is_some_and(|st| st.reason == Some(ReasonCode::CrashLoop))
    });
    let (_, rx) = hub.subscribe();
    let end = Instant::now() + Duration::from_secs(20);
    let mut boards = 0;
    while boards < 3 {
        assert!(Instant::now() < end, "no board sample after the crash loop");
        if let Ok(Item::Board(..)) = rx.recv_timeout(Duration::from_millis(100)) {
            boards += 1;
        }
    }
    let state = hub.current(Source::Pawnio).map(|st| st.state);
    rmsdk.stop();
    pawnio.stop();
    assert_eq!(state, Some(State::Running));
}

#[test]
#[ignore = "helper process of the PawnIO supervisor tests"]
fn fake_pawnio_helper() {
    let mode = std::env::var("PERFY_T_PAWNIO").unwrap();
    let mut channel = perfy_win::helper::ChildChannel::from_environment().unwrap();
    let mut seq = 0u64;
    let st = |state| Body::Status(Status::new(state, None, 0, "fake"));
    match mode.as_str() {
        "devices" => {
            let devices = Body::Status(Status::new(
                State::Starting,
                None,
                0,
                "devices io=D592@0A20 ccd=2 dimm=51,53",
            ));
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Starting));
            send(&mut channel, &mut seq, Source::Pawnio, devices);
            std::thread::sleep(Duration::from_secs(5));
        }
        "start-sequence" => {
            // As pawnio_helper's load and start: the statuses back to back, and again on Resume.
            let start = |channel: &mut perfy_win::helper::ChildChannel, seq: &mut u64| {
                for detail in [
                    "detecting the devices",
                    "devices io=D592@0A20 ccd=2 dimm=51,53",
                ] {
                    let b = Body::Status(Status::new(State::Starting, None, 0, detail));
                    send(channel, seq, Source::Pawnio, b);
                }
                send(channel, seq, Source::Pawnio, st(State::Running));
            };
            let loaded = "PawnIOLib loaded and audited (24 modules)";
            let b = Body::Status(Status::new(State::Starting, None, 0, loaded));
            send(&mut channel, &mut seq, Source::Pawnio, b);
            start(&mut channel, &mut seq);
            let end = Instant::now() + Duration::from_secs(60);
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                let b = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
                send(
                    &mut channel,
                    &mut seq,
                    Source::Pawnio,
                    Body::Board(Box::new(b)),
                );
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command => match Command::decode(&command).unwrap() {
                        Command::Resume => start(&mut channel, &mut seq),
                        Command::Stop => return,
                    },
                    perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "chip-ids" => {
            let chips = |detail: &str| Body::Status(Status::new(State::Running, None, 0, detail));
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Starting));
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Running));
            std::thread::sleep(Duration::from_millis(400));
            let line = "Super I/O chip IDs 0x2E=0xD802 0x4E=none";
            send(&mut channel, &mut seq, Source::Pawnio, chips(line));
            std::thread::sleep(Duration::from_millis(400));
            let bad = "Super I/O chip IDs 0x2E=0xZZZZ 0x4E=-";
            send(&mut channel, &mut seq, Source::Pawnio, chips(bad));
            let end = Instant::now() + Duration::from_secs(20);
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                let b = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
                let board = Body::Board(Box::new(b));
                send(&mut channel, &mut seq, Source::Pawnio, board);
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command | perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "chip-ids-repeat" | "chip-ids-many" => {
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Starting));
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Running));
            let lines: Vec<String> = if mode == "chip-ids-many" {
                (0..40u16)
                    .map(|i| format!("Super I/O chip IDs 0x2E={:#06X} 0x4E=-", 0xD000 + i))
                    .collect()
            } else {
                let (a, b) = (
                    "Super I/O chip IDs 0x2E=0xD802 0x4E=none",
                    "Super I/O chip IDs 0x2E=0xD592 0x4E=-",
                );
                [a, a, b, b, a].map(str::to_owned).to_vec()
            };
            for line in lines {
                let status = Status::new(State::Running, None, 0, &line);
                send(&mut channel, &mut seq, Source::Pawnio, Body::Status(status));
                std::thread::sleep(Duration::from_millis(300));
            }
            let end = Instant::now() + Duration::from_secs(20);
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                let b = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
                let board = Body::Board(Box::new(b));
                send(&mut channel, &mut seq, Source::Pawnio, board);
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command | perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "held" | "held-many" => {
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Starting));
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Running));
            std::thread::sleep(Duration::from_millis(400));
            let failed = |detail: &str| {
                Status::new(State::Unavailable, Some(ReasonCode::Transient), 0, detail)
            };
            let running = |line: &str| Status::new(State::Running, None, 0, line);
            let statuses: Vec<Status> = if mode == "held-many" {
                (0..40)
                    .map(|i| running(&format!("ISA bus held: error {i}")))
                    .collect()
            } else {
                let isa = "ISA bus held: ReadConfigWord(ChipId) failed: HRESULT 0x8007001F";
                let smbus = "SMBus held: SmbusIdentity failed: HRESULT 0x8007001F";
                // While Unavailable: the same line twice and another bus's (swallowed), then lines that are not one
                // (relayed as Running): nothing after the mark, a code.
                vec![
                    failed("before the lines"),
                    running(isa),
                    running(isa),
                    running(smbus),
                    running("ISA bus held: "),
                    failed("a line with a code next"),
                    Status::new(State::Running, None, 7, "PCI bus held: with a code"),
                ]
            };
            for status in statuses {
                send(&mut channel, &mut seq, Source::Pawnio, Body::Status(status));
                std::thread::sleep(Duration::from_millis(300));
            }
            let end = Instant::now() + Duration::from_secs(20);
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                let b = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
                let board = Body::Board(Box::new(b));
                send(&mut channel, &mut seq, Source::Pawnio, board);
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command | perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "held-resume" => {
            // As pawnio_helper's start, then the same held-bus line after the start and after each Resume.
            let line = "ISA bus held: ReadConfigWord(ChipId) failed: HRESULT 0x8007001F";
            let start = |channel: &mut perfy_win::helper::ChildChannel, seq: &mut u64| {
                for detail in [
                    "detecting the devices",
                    "devices io=D592@0A20 ccd=2 dimm=51,53",
                ] {
                    let b = Body::Status(Status::new(State::Starting, None, 0, detail));
                    send(channel, seq, Source::Pawnio, b);
                }
                send(channel, seq, Source::Pawnio, st(State::Running));
                std::thread::sleep(Duration::from_millis(400));
                let held = Body::Status(Status::new(State::Running, None, 0, line));
                send(channel, seq, Source::Pawnio, held);
            };
            start(&mut channel, &mut seq);
            let end = Instant::now() + Duration::from_secs(60);
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                let b = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
                send(
                    &mut channel,
                    &mut seq,
                    Source::Pawnio,
                    Body::Board(Box::new(b)),
                );
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command => match Command::decode(&command).unwrap() {
                        Command::Resume => start(&mut channel, &mut seq),
                        Command::Stop => return,
                    },
                    perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "held-rmsdk" => {
            let rm =
                |state, reason, detail: &str| Body::Status(Status::new(state, reason, 0, detail));
            send(&mut channel, &mut seq, Source::Rmsdk, st(State::Starting));
            send(&mut channel, &mut seq, Source::Rmsdk, st(State::Running));
            std::thread::sleep(Duration::from_millis(400));
            let transient = Some(ReasonCode::Transient);
            for body in [
                rm(State::Unavailable, transient, "before the line"),
                rm(State::Running, None, "ISA bus held: simulated module error"),
                rm(State::Unavailable, transient, "after the line"),
            ] {
                send(&mut channel, &mut seq, Source::Rmsdk, body);
                std::thread::sleep(Duration::from_millis(300));
            }
            let mut command = [0u8; COMMAND_LEN];
            let end = Instant::now() + Duration::from_secs(30);
            while Instant::now() < end {
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command | perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "crash" => std::process::exit(9),
        "wrong-source" => {
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Starting));
            send(&mut channel, &mut seq, Source::Rmsdk, st(State::Running));
            std::thread::sleep(Duration::from_secs(5));
        }
        _ => {
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Starting));
            send(&mut channel, &mut seq, Source::Pawnio, st(State::Running));
            let end = Instant::now() + Duration::from_secs(60);
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                let b = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
                send(
                    &mut channel,
                    &mut seq,
                    Source::Pawnio,
                    Body::Board(Box::new(b)),
                );
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command | perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}
