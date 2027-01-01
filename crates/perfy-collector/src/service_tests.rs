//! Tests of the service entry point with a fake dispatcher: the real status core of `perfy_win::service` with a
//! recording reporter, the real control handler and the real host on the service layout over a scratch tree.

use super::*;
use perfy_collect::provider::{Cadence, FrameWriter, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::units::{Resolution, Unit};
use perfy_testkit::TestDir;
use perfy_win::service::{
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, Reporter,
    SERVICE_RUNNING as RUNNING, SERVICE_START_PENDING as START_PENDING, SERVICE_STATUS,
    SERVICE_STOP_PENDING as STOP_PENDING, SERVICE_STOPPED as STOPPED,
};
use std::time::Instant;

/// (state, checkpoint, wait hint, specific exit code) of each report.
#[derive(Default)]
struct Recorder(Mutex<Vec<(u32, u32, u32, u32)>>);

impl Recorder {
    fn reports(&self) -> Vec<(u32, u32, u32, u32)> {
        self.0.lock().expect("lock").clone()
    }
}

impl Reporter for Recorder {
    fn report(&self, s: &SERVICE_STATUS) {
        self.0.lock().expect("lock").push((
            s.dwCurrentState,
            s.dwCheckPoint,
            s.dwWaitHint,
            s.dwServiceSpecificExitCode,
        ));
    }
}

/// What the recording provider saw.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    Tick,
    Event(RuntimeEvent),
}

struct Probe(Arc<Mutex<Vec<Seen>>>);

impl Provider for Probe {
    fn source(&self) -> &str {
        "probe"
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        vec![SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new("test.load").expect("metric"),
                entity: EntityKey::system(),
                source: SourceName::new("probe").expect("source"),
            },
            unit: Unit::Ratio,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(0.001).expect("lsb"),
            counter_bits: None,
        }]
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.0.lock().expect("lock").push(Seen::Tick);
        out.put(0, 0.25);
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        self.0.lock().expect("lock").push(Seen::Event(*event));
    }
}

/// The fake dispatcher: the SCM adapter's part of the contract (START_PENDING before the body, STOPPED with its
/// exit code after it; the body reports RUNNING), the real core, and controls delivered through `control`.
struct FakeScm {
    core: Arc<Core>,
    reports: Arc<Recorder>,
    body: std::thread::JoinHandle<u32>,
}

impl FakeScm {
    fn start(handler: ScmCommands, body: impl FnOnce(&Core) -> u32 + Send + 'static) -> FakeScm {
        let reports = Arc::new(Recorder::default());
        let core = Arc::new(Core::new(
            ACCEPTED,
            Arc::new(handler),
            Arc::clone(&reports) as Arc<dyn Reporter>,
        ));
        let running = Arc::clone(&core);
        let body = std::thread::spawn(move || {
            running.starting();
            let code = body(&running);
            running.stopped(code);
            code
        });
        FakeScm {
            core,
            reports,
            body,
        }
    }

    fn control(&self, control: Control) -> u32 {
        self.core.control(control)
    }

    fn join(self) -> (u32, Vec<(u32, u32, u32, u32)>) {
        let code = self.body.join().expect("body");
        (code, self.reports.reports())
    }
}

/// A scratch service tree (`data`, `logs`, `config.toml`) as the installer leaves it.
fn tree(label: &str, config: Option<&str>) -> (TestDir, ServicePaths) {
    let dir = TestDir::new(label);
    let paths = ServicePaths {
        root: dir.join("Perfy"),
    };
    std::fs::create_dir(&paths.root).expect("root");
    std::fs::create_dir(paths.data()).expect("data");
    std::fs::create_dir(paths.logs()).expect("logs");
    if let Some(text) = config {
        // With the installer's descriptor (the test user in place of Administrators): the temporary folder's
        // inherited ACL may grant others write access.
        let trust = Trust::for_tests().expect("not elevated");
        let sddl = crate::programdata::config_sddl(&trust, &trust.owners[0]);
        let mut sd = perfy_win::sddl::SecurityDescriptor::from_sddl(&sddl).expect("sddl");
        perfy_win::fsobj::create_file(
            paths.config().to_str().expect("path"),
            &mut sd,
            text.as_bytes(),
        )
        .expect("config.toml");
    }
    (dir, paths)
}

/// The service's config check with the test user in place of Administrators.
fn test_access() -> crate::config_file::Access {
    let trust = Trust::for_tests().expect("not elevated");
    crate::config_file::Access::AdminOnly(trust.admins)
}

fn wait_for(what: &str, seen: &Mutex<Vec<Seen>>, pred: impl Fn(&[Seen]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if pred(&seen.lock().expect("lock")) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {:?}", seen.lock());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn log_text(paths: &ServicePaths) -> String {
    std::fs::read_dir(paths.logs())
        .expect("log folder")
        .map(|e| std::fs::read_to_string(e.expect("entry").path()).expect("read"))
        .collect()
}

#[test]
fn every_accepted_control_maps_to_the_console_command_and_the_rest_to_none() {
    let table = [
        (Control::Stop, Some(HostCommand::Stop)),
        (Control::Shutdown, Some(HostCommand::Preshutdown)),
        (Control::Preshutdown, Some(HostCommand::Preshutdown)),
        (Control::ParamChange, Some(HostCommand::Reload)),
        (
            Control::SessionChange {
                event: 5,
                session: Some(1),
            },
            Some(HostCommand::SessionChange),
        ),
        (
            Control::Power {
                event: PBT_APMSUSPEND,
            },
            Some(HostCommand::Suspend),
        ),
        (
            Control::Power {
                event: PBT_APMRESUMEAUTOMATIC,
            },
            Some(HostCommand::Resume),
        ),
        // The resume with a user present follows the automatic one: one resume only.
        (
            Control::Power {
                event: PBT_APMRESUMESUSPEND,
            },
            None,
        ),
        (Control::Power { event: 0x8013 }, None),
        (Control::Interrogate, None),
        (Control::Other(200), None),
    ];
    for (control, command) in table {
        assert_eq!(command_for(control), command, "{control:?}");
    }
    for control in [
        Control::Stop,
        Control::Shutdown,
        Control::Preshutdown,
        Control::ParamChange,
        Control::Power { event: 4 },
        Control::SessionChange {
            event: 5,
            session: None,
        },
    ] {
        let bit = control.accept_bit().expect("accept bit");
        assert_ne!(ACCEPTED & bit, 0, "{control:?} is accepted");
    }
}

/// The service's controls drive the same host paths as the console host's standard-input commands: a suspend is
/// held until the host flushed (the provider receives it at its lane's next wake), a resume and a PARAMCHANGE
/// reach the provider, unknown codes are refused, and PRESHUTDOWN stops cleanly well within the wait hint
/// with the SCM status sequence START_PENDING, RUNNING, STOP_PENDING (advancing), STOPPED (0).
#[test]
fn scm_controls_drive_the_host_like_its_standard_input_commands() {
    let (_dir, paths) = tree("service-controls", Some("config_version = 1\n"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let mut layout = Layout::service(&paths, ack);
    layout.config_access = test_access();
    let args = service_args(&paths, Source::None);
    let provider = Probe(Arc::clone(&seen));
    let log = logging::service(&paths.data());
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, vec![Box::new(provider)], &commands, &log)
    });
    wait_for("first tick", &seen, |s| s.contains(&Seen::Tick));

    let t = Instant::now();
    assert_eq!(
        scm.control(Control::Power {
            event: PBT_APMSUSPEND
        }),
        NO_ERROR
    );
    assert!(t.elapsed() < SUSPEND_HOLD + Duration::from_millis(200));
    // The acknowledgement waits for the supervisor's flush and the store's commit; the lane hands the Suspend to
    // the provider at its own wake, which can come after the handler returned.
    wait_for("suspend", &seen, |s| {
        s.contains(&Seen::Event(RuntimeEvent::Suspend))
    });
    assert_eq!(
        scm.control(Control::Power {
            event: PBT_APMRESUMESUSPEND
        }),
        NO_ERROR
    );
    assert_eq!(
        scm.control(Control::Power {
            event: PBT_APMRESUMEAUTOMATIC
        }),
        NO_ERROR
    );
    wait_for("resume", &seen, |s| {
        s.contains(&Seen::Event(RuntimeEvent::Resume))
    });
    let resumes = |s: &[Seen]| {
        s.iter()
            .filter(|e| **e == Seen::Event(RuntimeEvent::Resume))
            .count()
    };

    std::fs::write(
        paths.config(),
        "config_version = 1\n[log]\nlevel = \"debug\"\n",
    )
    .expect("config");
    assert_eq!(scm.control(Control::ParamChange), NO_ERROR);
    wait_for("PARAMCHANGE", &seen, |s| {
        s.contains(&Seen::Event(RuntimeEvent::ConfigChanged))
    });
    assert_eq!(
        scm.control(Control::SessionChange {
            event: 5,
            session: Some(2)
        }),
        NO_ERROR
    );
    assert_eq!(
        scm.control(Control::Other(200)),
        scm::ERROR_CALL_NOT_IMPLEMENTED
    );

    let t = Instant::now();
    assert_eq!(scm.control(Control::Preshutdown), NO_ERROR);
    let (code, reports) = scm.join();
    let stop = t.elapsed();
    assert_eq!(code, 0);
    assert!(
        stop < Duration::from_millis(u64::from(scm::WAIT_HINT_MS) / 2),
        "the clean stop took {stop:?}"
    );
    assert_eq!(resumes(&seen.lock().expect("lock")), 1, "one resume");
    let states: Vec<u32> = reports.iter().map(|r| r.0).collect();
    assert_eq!(&states[..3], [START_PENDING, RUNNING, STOP_PENDING]);
    assert_eq!(reports.last(), Some(&(STOPPED, 0, 0, 0)));
    assert!(!states[2..].contains(&RUNNING), "{reports:?}");
    assert!(
        reports
            .iter()
            .filter(|r| r.0 == STOP_PENDING)
            .all(|r| r.2 == scm::WAIT_HINT_MS && r.1 >= 1)
    );
    let text = log_text(&paths);
    assert!(text.contains("INFO  host: service started"), "{text}");
    assert!(text.contains("config: reloaded: "), "{text}");
    assert!(
        text.contains("INFO  host: service stopped (preshutdown)"),
        "{text}"
    );
}

/// The production check refuses a `config.toml` the installer did not write (here: owned by the test user):
/// the service runs on the compiled defaults with ConfigError, and says why in its log.
#[test]
fn a_config_file_that_is_not_admin_only_is_ignored_with_config_error() {
    let (_dir, paths) = tree(
        "service-config-unsafe",
        Some("config_version = 1\n[log]\nlevel = \"debug\"\n"),
    );
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let layout = Layout::service(&paths, ack);
    let args = service_args(&paths, Source::None);
    let log = logging::service(&paths.data());
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, Vec::new(), &commands, &log)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(scm.control(Control::Stop), NO_ERROR);
    assert_eq!(scm.join().0, 0);
    let text = log_text(&paths);
    assert!(
        text.contains("ERROR config: configuration ")
            && text.contains("rejected, compiled defaults in use; log level info")
            && text.contains("is not an administrator); the file is ignored"),
        "{text}"
    );
}

#[test]
fn readers_must_be_user_account_sids() {
    let user = "S-1-5-21-1-2-3-1001";
    let unresolved = |_: &str| Ok(None);
    assert_eq!(
        readers(Ok(Some(vec![format!(" {user} ")])), &unresolved),
        Ok(vec![user.to_owned()])
    );
    // Item 211 (D-08): the installer accepts a Microsoft Entra ID reader, and so does the collector.
    let entra = "S-1-12-1-1111111111-2222222222-3333333333-4294967295";
    assert_eq!(
        readers(Ok(Some(vec![entra.to_owned()])), &unresolved),
        Ok(vec![entra.to_owned()])
    );
    for (found, why) in [
        (Ok(None), "is missing or empty"),
        (Ok(Some(vec![String::new()])), "is missing or empty"),
        (
            Ok(Some(vec!["S-1-5-4".to_owned()])),
            "not a user account SID",
        ),
        (Ok(Some(vec!["BA".to_owned()])), "is not a SID"),
        (Err("access denied".to_owned()), "access denied"),
    ] {
        let (code, e) = readers(found, &unresolved).expect_err(why);
        assert_eq!(code, exit::NO_READER);
        assert!(e.contains(why), "{e}");
    }
}

/// SG2 B1-F03: a reader SID that resolves to a group or alias (here the machine's `None` group, `-513`, which
/// holds every local user) is refused, as are duplicates and more than four readers; a user, or a SID that
/// does not resolve, is accepted.
#[test]
fn group_duplicate_and_surplus_readers_are_refused() {
    let user = "S-1-5-21-1-2-3-1001";
    let group = "S-1-5-21-1-2-3-513";
    let kind_of = |sid: &str| {
        // 2 is SidTypeGroup.
        Ok(Some(if sid.ends_with("-513") {
            2
        } else {
            perfy_win::account::SID_TYPE_USER
        }))
    };
    assert_eq!(
        readers(Ok(Some(vec![user.to_owned()])), &kind_of),
        Ok(vec![user.to_owned()])
    );
    let many: Vec<String> = (1001..1006)
        .map(|r| format!("S-1-5-21-1-2-3-{r}"))
        .collect();
    for (list, why) in [
        (vec![group.to_owned()], "is not a user account (SID type 2)"),
        (vec![user.to_owned(), user.to_owned()], "is listed twice"),
        (many, "5 readers, at most 4"),
    ] {
        let (code, e) = readers(Ok(Some(list)), &kind_of).expect_err(why);
        assert_eq!(code, exit::NO_READER);
        assert!(e.contains(why), "{e}");
    }
    // The real lookup: the `None` group of this machine's account domain is a group, never a user.
    let me = perfy_win::token::process_user_sid().expect("user");
    let domain = me.rsplit_once('-').expect("RID").0;
    let lookup = |sid: &str| {
        perfy_win::account::lookup_sid(sid)
            .map(|a| a.map(|a| a.kind))
            .map_err(|e| e.to_string())
    };
    let none_group = format!("{domain}-513");
    assert!(readers(Ok(Some(vec![none_group])), &lookup).is_err());
    assert_eq!(readers(Ok(Some(vec![me.clone()])), &lookup), Ok(vec![me]));
}

/// SG2 B1-F03: `HKLM\SOFTWARE\Perfy` must be owned by SYSTEM or Administrators with no other writer, as the
/// installer creates it; a user-owned key or a writable entry for Users refuses the start with code 7.
#[test]
fn the_settings_key_must_be_admin_only() {
    let service = perfy_ipc::sddl::PERFY_SERVICE;
    let sd = |sddl: &str| {
        perfy_win::sddl::SecurityDescriptor::from_sddl(sddl)
            .expect("sddl")
            .bytes()
            .to_vec()
    };
    let trusted = [
        perfy_win::secdesc::SYSTEM,
        perfy_win::secdesc::ADMINISTRATORS,
    ];
    let value = Some(vec!["S-1-5-21-1-2-3-1001".to_owned()]);
    let key = |sddl: &str| perfy_win::reg::KeyStrings {
        descriptor: sd(sddl),
        value: value.clone(),
    };
    let installed = format!(
        "O:BAD:P(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KR;;;BU)(A;CI;KR;;;{service})(A;CIIO;KA;;;CO)"
    );
    assert_eq!(
        settings_key(Ok(Some(key(&installed))), &trusted),
        Ok(value.clone())
    );
    assert_eq!(settings_key(Ok(None), &trusted), Ok(None));
    let me = perfy_win::token::process_user_sid().expect("user");
    for (sddl, why) in [
        (
            "O:BAD:P(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KRKW;;;BU)".to_owned(),
            "has write rights",
        ),
        (
            "O:BAD:P(A;CI;KA;;;SY)(A;;0x00000020;;;BU)".to_owned(),
            "has write rights",
        ),
        (
            format!("O:{me}D:P(A;CI;KA;;;SY)"),
            "is not an administrator",
        ),
    ] {
        let (code, e) = settings_key(Ok(Some(key(&sddl))), &trusted).expect_err(why);
        assert_eq!(code, exit::UNSAFE_SETTINGS, "{sddl}");
        assert!(e.contains(why), "{sddl}: {e}");
    }
    let (code, _) = settings_key(Err("access denied".to_owned()), &trusted).expect_err("read");
    assert_eq!(code, exit::NO_READER);
}

/// Only `NT SERVICE\Perfy` may create `Perfy.Ui.v1`: any other process (here the test, a standard user) is
/// refused before the pipe exists, and the service stops with the host-failure code.
#[test]
fn the_production_pipe_is_refused_to_any_other_account() {
    let user = perfy_win::token::process_user_sid().expect("user");
    let spec = PipeSpec::Service {
        readers: vec!["S-1-5-21-1-2-3-1001".to_owned()],
    };
    assert_eq!(spec.name(), "Perfy.Ui.v1");
    let e = spec.resolve(&user).expect_err("not the service");
    assert!(e.contains(r"served only by NT SERVICE\Perfy"), "{e}");
    let (name, sddl) = spec
        .resolve(perfy_ipc::sddl::PERFY_SERVICE)
        .expect("as the service");
    assert_eq!(name, "Perfy.Ui.v1");
    assert!(
        sddl.ends_with("(A;;0x0012008B;;;S-1-5-21-1-2-3-1001)S:(ML;;NRNW;;;S-1-16-8192)"),
        "{sddl}"
    );
    assert!(
        PipeSpec::Console("Perfy.Ui.v1".to_owned())
            .resolve(&user)
            .is_err(),
        "the console host cannot take the production name"
    );

    let (_dir, paths) = tree("service-pipe", None);
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let mut layout = Layout::service(&paths, ack);
    layout.pipe = Some(spec);
    let args = service_args(&paths, Source::None);
    let memory = perfy_model::log::Memory::default();
    let log = logging::service(&paths.data());
    log.add_target(Box::new(memory.clone()), Level::Debug, false);
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, Vec::new(), &commands, &log)
    });
    assert_eq!(scm.join().0, exit::HOST_FAILED);
    let lines = memory.lines().join("\n");
    assert!(
        lines.contains(r"served only by NT SERVICE\Perfy"),
        "{lines}"
    );
}

/// A STOP takes the console host's `q` path.
#[test]
fn stop_takes_the_stop_path() {
    let (_dir, paths) = tree("service-stop", None);
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let layout = Layout::service(&paths, ack);
    let args = service_args(&paths, Source::None);
    let log = logging::service(&paths.data());
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, Vec::new(), &commands, &log)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(scm.control(Control::Stop), NO_ERROR);
    let (code, reports) = scm.join();
    assert_eq!((code, reports.last()), (0, Some(&(STOPPED, 0, 0, 0))));
    assert!(log_text(&paths).contains("service stopped (stop requested)"));
}

/// The service never creates its tree: a missing data folder stops it with the host-failure code, the error
/// logged, and nothing created.
#[test]
fn a_missing_tree_stops_the_service_without_creating_anything() {
    let dir = TestDir::new("service-missing");
    let paths = ServicePaths {
        root: dir.join("Perfy"),
    };
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let layout = Layout::service(&paths, ack);
    let args = service_args(&paths, Source::None);
    let memory = perfy_model::log::Memory::default();
    let log = logging::service(&paths.data());
    log.add_target(Box::new(memory.clone()), Level::Debug, false);
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, Vec::new(), &commands, &log)
    });
    let (code, reports) = scm.join();
    assert_eq!(code, exit::HOST_FAILED);
    assert_eq!(
        reports.last(),
        Some(&(STOPPED, 0, 0, exit::HOST_FAILED)),
        "{reports:?}"
    );
    assert!(!paths.root.exists(), "nothing was created");
    let lines = memory.lines().join("\n");
    assert!(
        lines.contains("ERROR service: the data directory does not exist"),
        "{lines}"
    );
}

/// The privilege check comes first, then the image check; each failure has its own exit code.
#[test]
fn start_checks_refuse_extra_privileges_then_a_foreign_image() {
    let exe = std::env::current_exe().expect("test binary");
    let extra = vec![
        ("SeChangeNotifyPrivilege".to_owned(), 3),
        ("SeImpersonatePrivilege".to_owned(), 3),
    ];
    let (code, why) = start_checks(Ok(extra), &exe).expect_err("privileges");
    assert_eq!(code, exit::PRIVILEGES);
    assert!(why.contains("SeImpersonatePrivilege"), "{why}");
    let (code, _) = start_checks(Err("unreadable".to_owned()), &exe).expect_err("token");
    assert_eq!(code, exit::PRIVILEGES);
    let only = vec![("SeChangeNotifyPrivilege".to_owned(), 3)];
    let (code, why) = start_checks(Ok(only), &exe).expect_err("image");
    assert_eq!(code, exit::IMAGE);
    assert!(why.contains("runs only as"), "{why}");
}

/// A tree that is not the installer's stops the service with the UnsafeDirectoryAcl code, untouched.
#[test]
fn an_unverified_tree_refuses_the_start_with_unsafe_directory_acl() {
    let (_dir, paths) = tree("service-unverified", None);
    let trust = Trust::for_tests().expect("not elevated");
    let (code, why) = verify_tree(&paths, &trust).expect_err("default ACLs");
    assert_eq!(code, exit::UNSAFE_DIRECTORY);
    assert!(
        why.starts_with("UnsafeDirectoryAcl: ") && why.contains("not protected"),
        "{why}"
    );
    assert!(paths.root.is_dir() && !paths.config().exists());
}

/// SG2 B2-F06: a start refused by the checks (here an unverified tree) goes from START_PENDING straight to STOPPED
/// with its code, so `StartService` sees the refusal; RUNNING is reported only after the checks passed.
#[test]
fn running_is_reported_only_after_the_start_checks() {
    let (_dir, paths) = tree("service-refused-start", None);
    let trust = Trust::for_tests().expect("not elevated");
    let memory = perfy_model::log::Memory::default();
    let log = logging::service(&paths.data());
    log.add_target(Box::new(memory.clone()), Level::Debug, false);
    let (handler, _commands, _ack) = ScmCommands::new(SUSPEND_HOLD);
    let refused = FakeScm::start(handler, move |core| {
        start_then_serve(core, &log, || verify_tree(&paths, &trust), |_tree| 0)
    });
    let (code, reports) = refused.join();
    assert_eq!(code, exit::UNSAFE_DIRECTORY);
    assert_eq!(
        reports,
        [
            (START_PENDING, 1, scm::WAIT_HINT_MS, 0),
            (STOPPED, 0, 0, exit::UNSAFE_DIRECTORY)
        ]
    );
    assert!(
        memory
            .lines()
            .join("\n")
            .contains("ERROR service: start refused: UnsafeDirectoryAcl: "),
        "{:?}",
        memory.lines()
    );
    let (handler, _commands, _ack) = ScmCommands::new(SUSPEND_HOLD);
    let log = crate::logging::null();
    let passed = FakeScm::start(handler, move |core| {
        start_then_serve(core, &log, || Ok(()), |()| 0)
    });
    let (code, reports) = passed.join();
    assert_eq!(code, 0);
    let states: Vec<u32> = reports.iter().map(|r| r.0).collect();
    assert_eq!(states, [START_PENDING, RUNNING, STOPPED]);
}

#[test]
fn outside_the_scm_the_message_names_1063_and_the_console_host() {
    let m = outside_scm_message(&perfy_win::Error::win32(
        "StartServiceCtrlDispatcherW",
        scm::ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ));
    assert!(m.contains("error 1063") && m.contains("--console"), "{m}");
    let other = outside_scm_message(&perfy_win::Error::win32(
        "StartServiceCtrlDispatcherW",
        scm::ERROR_SERVICE_ALREADY_RUNNING,
    ));
    assert!(other.contains("dispatcher failed"), "{other}");
}

/// A provider of catalogued series the classifier reads: four busy logical processors and the memory.
struct Busy(Arc<Mutex<Vec<Seen>>>);

impl Provider for Busy {
    fn source(&self) -> &str {
        "pdh-cpu"
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        let mut out: Vec<SeriesDesc> = (0..4u16)
            .filter_map(|lp| {
                perfy_model::metrics::desc(
                    "cpu.busy",
                    EntityKey::cpu_logical(0, 0, lp / 2, lp),
                    "pdh-cpu",
                )
                .ok()
            })
            .collect();
        for m in ["mem.total", "mem.available"] {
            out.extend(perfy_model::metrics::desc(m, EntityKey::memory(), "pdh-mem").ok());
        }
        out
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.0.lock().expect("lock").push(Seen::Tick);
        for i in 0..4 {
            out.put(i, 1.0);
        }
        out.put(4, 64e9);
        out.put(5, 32e9);
        Ok(())
    }
}

/// The service runs the online classifier like the console host: every second of the native source gets its
/// record in the `labels` group, and a busy machine ends up limited by CPU_ALL.
#[test]
fn the_service_runs_the_online_classifier() {
    let (_dir, paths) = tree("service-analytics", None);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let layout = Layout::service(&paths, ack);
    let args = service_args(&paths, Source::Native);
    let provider = Busy(Arc::clone(&seen));
    let log = logging::service(&paths.data());
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, vec![Box::new(provider)], &commands, &log)
    });
    wait_for("six ticks", &seen, |s| {
        s.iter().filter(|e| **e == Seen::Tick).count() >= 6
    });
    assert_eq!(scm.control(Control::Stop), NO_ERROR);
    let (code, _) = scm.join();
    assert_eq!(code, 0);
    let view = perfy_store::view::StoreView::open(&paths.data().join(crate::datadir::DB_FILE))
        .expect("view");
    let state = view
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "label.state")
        .expect("the label series are registered");
    let states: Vec<Option<f64>> = view
        .read_series(
            state.id,
            perfy_model::time::Timestamp::from_micros(0),
            perfy_model::time::Timestamp::from_micros(i64::MAX),
        )
        .expect("read")
        .points
        .into_iter()
        .map(|p| p.value)
        .collect();
    assert!(states.len() >= 6, "{states:?}");
    // Every second is ACTIVE; CPU_ALL turns ON after three seconds (the first inventory snapshot may restart
    // the classifier once, which delays it).
    assert!(
        states.iter().all(|s| matches!(s, Some(2.0 | 3.0))),
        "{states:?}"
    );
    assert_eq!(states.last(), Some(&Some(2.0)), "{states:?}");
}

/// An inventory snapshot whose one fact is its time: each differs from the one before, so the store keeps every
/// snapshot the inventory thread takes.
fn stamped(at: perfy_model::time::Timestamp) -> perfy_model::inventory::Snapshot {
    let mut facts = perfy_collect::inventory::Facts::default();
    facts.put("os.build", &at.micros().to_string());
    facts.into_snapshot(at)
}

/// The inventory snapshots stored so far.
fn stored_snapshots(paths: &ServicePaths) -> u64 {
    let db = paths.data().join(crate::datadir::DB_FILE);
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadOnly).expect("open");
    perfy_store::inventory::summary(&conn).expect("summary").0
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Item 462: the service takes an inventory snapshot after a resume (sensors.md §12), as the console host does. It
/// learns of the resume from the SCM's power event, which reaches the host as its `Resume` command, not from a
/// notification of its own (`Layout::os_power` is false): only the console host's notification requested the
/// snapshot, so the service's next one came from a device notice or the hourly snapshot.
#[test]
fn the_service_takes_an_inventory_snapshot_after_a_resume() {
    let (_dir, paths) = tree("service-resume-inventory", None);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let layout = Layout {
        inventory_read: stamped,
        ..Layout::service(&paths, ack)
    };
    assert!(!layout.os_power);
    let args = service_args(&paths, Source::Native);
    let provider = Probe(Arc::clone(&seen));
    let log = logging::service(&paths.data());
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, vec![Box::new(provider)], &commands, &log)
    });
    wait_for("first tick", &seen, |s| s.contains(&Seen::Tick));
    wait_until("the snapshot at start", || stored_snapshots(&paths) >= 1);
    let at_start = stored_snapshots(&paths);
    for event in [PBT_APMSUSPEND, PBT_APMRESUMEAUTOMATIC] {
        assert_eq!(scm.control(Control::Power { event }), NO_ERROR);
    }
    wait_for("resume", &seen, |s| {
        s.contains(&Seen::Event(RuntimeEvent::Resume))
    });
    wait_until("a snapshot after the resume", || {
        stored_snapshots(&paths) > at_start
    });
    assert_eq!(scm.control(Control::Stop), NO_ERROR);
    let (code, _) = scm.join();
    assert_eq!(code, 0);
}

/// Item 502: the service wakes the Advice worker at a resume (the SCM's power event, which reaches the host as its
/// `Resume` command), so that what fell due during the sleep runs then: the worker's timed wait does not count the
/// sleep. The worker logs the wake-up at the debug level; without the host's call, nothing wakes it.
#[test]
fn the_service_wakes_the_advice_worker_at_a_resume() {
    let (_dir, paths) = tree(
        "service-resume-advice",
        Some("config_version = 1\n[log]\nlevel = \"debug\"\n"),
    );
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let mut layout = Layout::service(&paths, ack);
    // The debug level of `config.toml`, which the test user owns.
    layout.config_access = test_access();
    // A console pipe (the service's own needs its account): it starts the IPC server, and with it the worker.
    let args = ConsoleArgs {
        pipe: Some(perfy_ipc::name::test_name()),
        ..service_args(&paths, Source::None)
    };
    let memory = perfy_model::log::Memory::default();
    let log = logging::service(&paths.data());
    log.add_target(Box::new(memory.clone()), Level::Debug, false);
    let scm = FakeScm::start(handler, move |core| {
        core.running();
        serve(&layout, &args, Vec::new(), &commands, &log)
    });
    let woken = || {
        memory
            .lines()
            .iter()
            .any(|l| l.contains(crate::ipc::advice_bg::RESUMED_TEXT))
    };
    for event in [PBT_APMSUSPEND, PBT_APMRESUMEAUTOMATIC] {
        assert_eq!(scm.control(Control::Power { event }), NO_ERROR);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while !woken() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let seen = woken();
    assert_eq!(scm.control(Control::Stop), NO_ERROR);
    let _ = scm.join();
    assert!(seen, "{}", memory.lines().join("\n"));
}
