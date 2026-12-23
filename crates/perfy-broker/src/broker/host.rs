//! The broker's two hosts (M4b, architecture.md §3.2): the service `PerfyBroker` (`--service`, only under the
//! SCM, as the installed `C:\Program Files\Perfy\perfy-broker.exe`) and the console host for development and
//! non-elevated tests (`--console --pipe <perfy-test-<uuid> | perfy-dev-<pid>-<hex>>`). Both run the same
//! [`Broker`]: the pipe server ([`super::server`]) and the Ryzen Master supervisor ([`super::supervisor`]),
//! sharing one [`Hub`].
//!
//! | | service | console host |
//! |---|---|---|
//! | pipe | `Perfy.Broker.v1`, owner SYSTEM, client `NT SERVICE\Perfy` | the `--pipe` name (never `Perfy.`), owner the current user, client `--client-sid` (default: the current user) |
//! | SDK folder | `RmsdkDir` of the admin-only `HKLM\SOFTWARE\Perfy` | `--rmsdk-dir` (development only), else not configured |
//! | PawnIO folder (M9.6) | `PawnioDir` of the same key | `--pawnio-dir` (development only), else not configured |
//! | disabled state | `RmsdkDisabled`, `PawnioDisabled` in the same key | in memory |
//! | switches `[vendors] rmsdk`, `pawnio` (item 499) | `C:\ProgramData\Perfy\config.toml`, admin-only | none: never turned off |
//! | bus mutexes (M9.6) | created when PawnIO is configured | the same |
//! | events ([`super::notice`]) | the `PerfyBroker` event source, if the installer registered it, and standard error | standard error |
//! | resume | `SERVICE_CONTROL_POWEREVENT` `PBT_APMRESUMEAUTOMATIC` | the line `resume` on standard input |
//! | end | the SCM's stop | `q` on standard input; the end of standard input, unless `--duration-s` bounds the run (SG5-F13) |
//!
//! The service checks before anything runs (TM-33, TM-35, as the collector): the process mitigations applied in
//! `main`, the token user is SYSTEM, the token holds no privilege but SeChangeNotifyPrivilege (the service's
//! required-privilege list), and the image is the installed one with admin-only ancestors.

use super::effects::Snapshot;
use super::hub::{Hub, Item};
use super::notice::{Notices, id};
use super::pins::{PAWNIO, RMSDK};
use super::server::{Server, ServerConfig};
use super::settings::{DisabledStore, MemoryStore, RegistryStore};
use super::supervisor::{Launch, Machine, Supervisor, Timings};
use perfy_model::accounts::{COLLECTOR_SERVICE_SID, SYSTEM_SID};
use perfy_model::config::{Vendor, VendorMode};
use perfy_wire::broker::{PIPE_NAME, SERVICE_NAME, Source, Status, pipe_sddl};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The installed folder of the service image (architecture.md §3.1 "Image rule").
pub const INSTALL_DIR: &str = r"C:\Program Files\Perfy";
/// The service image's file name.
pub const IMAGE_NAME: &str = "perfy-broker.exe";
/// The event-log source (registered by the installer with the broker image as message file).
pub const EVENT_SOURCE: &str = "PerfyBroker";

/// Where the SDK folder comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdkSource {
    /// The admin-only setting (service).
    Settings,
    /// Given on the command line (console host); `None`: not configured.
    Fixed(Option<String>),
}

/// The driver pre-flight (security-architecture.md §4 step 4 and §6, SG1-12): the pinned driver service exists,
/// is RUNNING, and its image (admin-only file and folders, one link, held while read) has the pinned SHA-256.
/// Read-only; Perfy never starts a driver.
pub fn driver_preflight(service: &str, sha256: &[u8; 32]) -> Result<(), String> {
    let config = perfy_win::scm::query_service(service)
        .map_err(|e| format!("cannot query the driver service: {e}"))?
        .ok_or("the driver service does not exist")?;
    if config.state != perfy_win::scm::RUNNING {
        return Err(format!(
            "the driver service is not running (state {})",
            config.state
        ));
    }
    let root = perfy_win::oscheck::system_root()
        .map_err(|e| format!("the Windows folder is not known: {e}"))?;
    let path = perfy_win::scm::driver_path(&config.image_path, &root)
        .ok_or("the driver ImagePath is not a plain path")?;
    let mut held = perfy_win::vendor::HeldFile::open(&path)
        .map_err(|e| format!("the driver image cannot be held: {e}"))?;
    held.check_acl()
        .map_err(|e| format!("the driver image is not admin-only: {e}"))?;
    let bytes = held
        .read_all()
        .map_err(|e| format!("the driver image cannot be read: {e}"))?;
    if perfy_win::sha256::sha256(&bytes) != *sha256 {
        return Err("the driver image SHA-256 is not the pinned one".to_owned());
    }
    Ok(())
}

/// The `[vendors]` switch of a helper source (item 499).
fn vendor_of(source: Source) -> Vendor {
    match source {
        Source::Pawnio => Vendor::PawnIo,
        Source::Rmsdk | Source::Broker => Vendor::RyzenMasterSdk,
    }
}

/// The machine of a real broker, for one helper source (`rmsdk` or `pawnio`).
pub struct RealMachine {
    pub source: Source,
    pub sdk: SdkSource,
    pub store: Box<dyn DisabledStore>,
    pub notices: Notices,
    /// Item 499: the configuration file with the source's switch (the service: [`SwitchFile::production`]); `None`:
    /// no file, the source is never turned off by one (the console host).
    pub config: Option<SwitchFile>,
}

/// Item 499 (review R499-1): the longest wait of the supervisor for a read of `config.toml`. The read takes
/// milliseconds; another process that holds the file (the collector's service account may read it, and so may open it
/// without sharing or take an oplock) must not hold the supervisor, whose thread also watches the helper.
pub const SWITCH_READ_WAIT: Duration = Duration::from_secs(1);

/// What reads a source's switch from a configuration file.
type SwitchRead = fn(&'static str, Vendor) -> Result<VendorMode, String>;

/// The configuration file of a service's machine, read on a thread of its own ([`SwitchFile::read`]).
pub struct SwitchFile {
    path: &'static str,
    read: SwitchRead,
    /// A read that did not end within its wait: the next call waits for it instead of starting another.
    pending: Option<std::sync::mpsc::Receiver<Result<VendorMode, String>>>,
}

impl SwitchFile {
    /// `C:\ProgramData\Perfy\config.toml`, read only when SYSTEM and Administrators alone may change it.
    pub fn production() -> SwitchFile {
        SwitchFile {
            path: super::settings::CONFIG_FILE,
            read: read_admin_only,
            pending: None,
        }
    }

    /// The switch of `vendor`, from a read on a thread of its own, waited for at most `wait`: a read that takes longer
    /// is an error, and the next call waits for that same read (one thread at most is held by a held file).
    fn switch(&mut self, vendor: Vendor, wait: Duration) -> Result<VendorMode, String> {
        use std::sync::mpsc::RecvTimeoutError;
        let path = self.path;
        let rx = match self.pending.take() {
            Some(rx) => rx,
            None => {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let read = self.read;
                std::thread::Builder::new()
                    .name("perfy-config-read".to_owned())
                    .spawn(move || {
                        let _ = tx.send(read(path, vendor));
                    })
                    .map_err(|e| format!("{path}: the read cannot start: {e}"))?;
                rx
            }
        };
        match rx.recv_timeout(wait) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                self.pending = Some(rx);
                Err(format!(
                    "{path}: the read did not end within {} ms; another process may hold the file",
                    wait.as_millis()
                ))
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err(format!("{path}: the read ended without a result"))
            }
        }
    }
}

/// The production read of a switch: the file only when SYSTEM and Administrators alone may change it (TM-42).
fn read_admin_only(path: &'static str, vendor: Vendor) -> Result<VendorMode, String> {
    let trusted = [
        perfy_win::secdesc::SYSTEM,
        perfy_win::secdesc::ADMINISTRATORS,
    ];
    super::settings::vendor_switch(path, &trusted, vendor)
}

impl RealMachine {
    /// The pinned driver service and image hash of the source.
    fn driver(&self) -> (&'static str, &'static [u8; 32]) {
        match self.source {
            Source::Pawnio => (PAWNIO.driver_service, &PAWNIO.driver_sha256),
            Source::Rmsdk | Source::Broker => (RMSDK.driver_service, &RMSDK.driver_sha256),
        }
    }
}

impl Machine for RealMachine {
    fn sdk_dir(&mut self) -> Result<Option<String>, String> {
        match (&self.sdk, self.source) {
            (SdkSource::Settings, Source::Pawnio) => super::settings::pawnio_dir(),
            (SdkSource::Settings, _) => super::settings::rmsdk_dir(),
            (SdkSource::Fixed(d), _) => Ok(d.clone()),
        }
    }
    fn preflight(&mut self) -> Result<(), String> {
        let (service, sha256) = self.driver();
        driver_preflight(service, sha256)
    }
    fn switch(&mut self) -> Result<VendorMode, String> {
        let vendor = vendor_of(self.source);
        match &mut self.config {
            Some(file) => file.switch(vendor, SWITCH_READ_WAIT),
            None => Ok(VendorMode::Auto),
        }
    }
    fn snapshot(&mut self) -> Snapshot {
        // DEC-176: services whose image is in the SDK's or PawnIO's folder are related to the helper; the pinned
        // folders, the SDK's whole install folder (its `bin` parent) included (review L1: not the settings,
        // whose read could fail open).
        let sdk_root = std::path::Path::new(super::pins::RMSDK_DIR)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| super::pins::RMSDK_DIR.to_owned());
        let related = [sdk_root, super::pins::PAWNIO_DIR.to_owned()];
        Snapshot::take(self.driver().0, &related)
    }
    fn source(&self) -> Source {
        self.source
    }
    fn store(&mut self) -> &mut dyn DisabledStore {
        self.store.as_mut()
    }
    fn error_event(&mut self, text: &str) {
        self.notices.error(text);
    }
    fn info_event(&mut self, text: &str) {
        self.notices.info(id::STATE, text);
    }
    fn chip_ids_event(&mut self, text: &str) {
        self.notices.info(id::CHIP_IDS, text);
    }
    fn bus_held_event(&mut self, text: &str) {
        self.notices.info(id::BUS_HELD, text);
    }
}

/// The descriptor of the bus mutexes the broker creates (security-architecture.md §6): SYSTEM and Administrators
/// may wait and release, nobody else.
pub const BUS_MUTEX_SDDL: &str = "D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)";

/// The bus mutexes the broker creates: all three when PawnIO is configured; `Global\Access_PCI` alone when only
/// the Ryzen Master SDK is (its helper holds it around each `GetCPUParameters`, DEC-107 D3 B); none otherwise.
pub fn mutex_buses(pawnio: bool, rmsdk: bool) -> &'static [super::pawnio_calls::Bus] {
    use super::pawnio_calls::Bus;
    match (pawnio, rmsdk) {
        (true, _) => &Bus::ALL,
        (false, true) => &[Bus::Pci],
        (false, false) => &[],
    }
}

/// Creates the missing `Global\Access_*` mutexes of `buses` (or opens the existing ones) and returns their
/// handles, which the broker keeps while it runs; a name that cannot be created or opened is logged (the helper
/// then reports it), never fatal for the broker.
pub fn bus_mutexes(
    notices: &Notices,
    buses: &[super::pawnio_calls::Bus],
) -> Vec<perfy_win::busmutex::BusMutex> {
    let mut out = Vec::new();
    for bus in buses {
        let name = bus.mutex_name();
        match perfy_win::busmutex::BusMutex::create(name, BUS_MUTEX_SDDL) {
            Ok((m, created)) => {
                if created {
                    notices.info(
                        id::STATE,
                        &format!("broker: created the missing bus mutex {name}"),
                    );
                }
                out.push(m);
            }
            Err(e) => notices.error(&format!(
                "broker: the bus mutex {name} cannot be created or opened: {e}"
            )),
        }
    }
    out
}

/// A running broker: the pipe server, the supervisors of the two helper sources, the bus mutexes.
pub struct Broker {
    pub hub: Arc<Hub>,
    server: Server,
    supervisor: Supervisor,
    pawnio: Supervisor,
    _bus_mutexes: Vec<perfy_win::busmutex::BusMutex>,
    /// The copy the helpers run from (item 217; the service only), removed after they have ended.
    helper_image: Option<super::helper_image::HelperImage>,
}

impl Broker {
    /// Starts the pipe first (a taken name stops the start before any helper runs), then the bus mutexes
    /// ([`mutex_buses`]: those of the configured sources), then the supervisors. `helper_image`: the copy the
    /// helpers run from (the service, item 217); `None` runs them from this executable (the console host, or the
    /// service when the copy could not be prepared).
    pub fn start(
        pipe: ServerConfig,
        machine: RealMachine,
        pawnio: RealMachine,
        timings: Timings,
        helper_image: Option<super::helper_image::HelperImage>,
    ) -> Result<Broker, String> {
        let image = helper_image.as_ref().map(|i| i.path().to_owned());
        match Broker::start_parts(pipe, machine, pawnio, timings, image) {
            Ok(mut broker) => {
                broker.helper_image = helper_image;
                Ok(broker)
            }
            // Security review of 217, L2: a start that fails removes the copy (its helpers ended with it).
            Err(e) => {
                if let Some(image) = helper_image {
                    let _ = super::helper_image::release(image);
                }
                Err(e)
            }
        }
    }

    /// [`Broker::start`] without the copy's ownership: `image` is the helpers' executable when given.
    fn start_parts(
        pipe: ServerConfig,
        machine: RealMachine,
        pawnio: RealMachine,
        timings: Timings,
        image: Option<String>,
    ) -> Result<Broker, String> {
        let hub = Arc::new(Hub::default());
        let server = Server::start_with(pipe, Arc::clone(&hub), machine.notices.clone())?;
        let mut machine = machine;
        let mut pawnio = pawnio;
        let buses = mutex_buses(
            matches!(pawnio.sdk_dir(), Ok(Some(_))),
            cfg!(feature = "rmsdk") && matches!(machine.sdk_dir(), Ok(Some(_))),
        );
        let bus_mutexes = bus_mutexes(&pawnio.notices, buses);
        let supervisor = Supervisor::start(
            Box::new(machine),
            Launch::production()?.with_image(image.clone()),
            Arc::clone(&hub),
            timings,
            cfg!(feature = "rmsdk"),
        )?;
        let pawnio = Supervisor::start(
            Box::new(pawnio),
            Launch::pawnio()?.with_image(image),
            Arc::clone(&hub),
            timings,
            true,
        )?;
        Ok(Broker {
            hub,
            server,
            supervisor,
            pawnio,
            _bus_mutexes: bus_mutexes,
            helper_image: None,
        })
    }

    pub fn resume(&self) {
        self.supervisor.resume();
        self.pawnio.resume();
    }

    /// The pipe server's fatal error (a squatter took the name's instances).
    pub fn fatal(&self) -> Option<String> {
        self.server.fatal()
    }

    /// Stops the helpers first (Stop, then the job), then the pipe; the bus mutexes are closed last.
    pub fn stop(self) {
        self.supervisor.stop();
        self.pawnio.stop();
        self.server.stop();
        if let Some(image) = self.helper_image {
            let _ = super::helper_image::release(image);
        }
    }
}

/// Console-host arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleArgs {
    pub pipe: String,
    pub client_sid: Option<String>,
    pub rmsdk_dir: Option<String>,
    pub pawnio_dir: Option<String>,
    pub duration_s: Option<u64>,
}

/// Console-host pipe names (ipc.md §5): `perfy-test-<uuid>` or `perfy-dev-<pid>-<hex>`; names starting with
/// `Perfy.` (any case) belong to the installed services.
pub fn check_console_pipe(name: &str) -> Result<(), String> {
    if name
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("perfy."))
    {
        return Err(
            "pipe names starting with Perfy. are reserved for the installed services".to_owned(),
        );
    }
    let hex = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let ok = if let Some(uuid) = name.strip_prefix("perfy-test-") {
        let parts: Vec<&str> = uuid.split('-').collect();
        parts.len() == 5
            && parts
                .iter()
                .zip([8, 4, 4, 4, 12])
                .all(|(p, n)| p.len() == n && hex(p))
    } else if let Some(rest) = name.strip_prefix("perfy-dev-") {
        rest.split_once('-').is_some_and(|(pid, r)| {
            (1..=10).contains(&pid.len())
                && pid.bytes().all(|b| b.is_ascii_digit())
                && (8..=32).contains(&r.len())
                && hex(r)
        })
    } else {
        false
    };
    if ok {
        Ok(())
    } else {
        Err(
            "console-host pipe names are perfy-dev-<pid>-<random hex> or perfy-test-<uuid>"
                .to_owned(),
        )
    }
}

/// Parses `--console --pipe <name> [--client-sid <sid>] [--rmsdk-dir <dir>] [--pawnio-dir <dir>]
/// [--duration-s <n>]` (the arguments after `--console`).
pub fn parse_console(args: &[String]) -> Result<ConsoleArgs, String> {
    let mut out = ConsoleArgs {
        pipe: String::new(),
        client_sid: None,
        rmsdk_dir: None,
        pawnio_dir: None,
        duration_s: None,
    };
    let mut it = args.iter();
    while let Some(key) = it.next() {
        let value = it.next().ok_or(format!("{key} needs a value"))?;
        let slot_taken = |taken: bool| {
            if taken {
                Err(format!("{key} is given twice"))
            } else {
                Ok(())
            }
        };
        match key.as_str() {
            "--pipe" => {
                slot_taken(!out.pipe.is_empty())?;
                check_console_pipe(value)?;
                out.pipe = value.clone();
            }
            "--client-sid" => {
                slot_taken(out.client_sid.is_some())?;
                if !perfy_win::token::is_sid_text(value) {
                    return Err("--client-sid needs a SID".to_owned());
                }
                out.client_sid = Some(value.clone());
            }
            "--rmsdk-dir" => {
                slot_taken(out.rmsdk_dir.is_some())?;
                super::settings::check_sdk_dir(value)?;
                out.rmsdk_dir = Some(value.clone());
            }
            "--pawnio-dir" => {
                slot_taken(out.pawnio_dir.is_some())?;
                super::settings::check_local_dir(value)?;
                out.pawnio_dir = Some(value.clone());
            }
            "--duration-s" => {
                slot_taken(out.duration_s.is_some())?;
                out.duration_s = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|n| (1..=86_400).contains(n))
                        .ok_or("--duration-s accepts 1 to 86400")?,
                );
            }
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    if out.pipe.is_empty() {
        return Err("--pipe is required".to_owned());
    }
    Ok(out)
}

/// A standard-input command of the console host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Quit,
    Resume,
}

/// Reads the console host's commands from `input` on a thread. The end of the input (or a failed read) sends
/// `Quit` only when `end_quits`; otherwise the watch just ends (the channel disconnects). A run bounded by
/// `--duration-s` passes `false` (SG5-F13): under the staged batch's task the input of `cmd.exe` may be closed or
/// invalid, and the run must still last its duration.
fn watch_lines<R: std::io::BufRead + Send + 'static>(
    mut input: R,
    end_quits: bool,
) -> std::sync::mpsc::Receiver<Line> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("perfy-broker-stdin".to_owned())
        .spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                match input.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        if end_quits {
                            let _ = tx.send(Line::Quit);
                        }
                        return;
                    }
                    Ok(_) => {}
                }
                let cmd = match line.trim() {
                    "q" | "quit" => Line::Quit,
                    "resume" => Line::Resume,
                    _ => continue,
                };
                if tx.send(cmd).is_err() {
                    return;
                }
            }
        });
    rx
}

/// `perfy-broker --console ...`: returns the process exit code. Prints one line per published status
/// ([`ConsoleFeed`]).
pub fn console(args: &[String]) -> u8 {
    let parsed = match parse_console(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("perfy-broker --console: {e}");
            return 2;
        }
    };
    let me = match perfy_win::token::process_user_sid() {
        Ok(me) => me,
        Err(e) => {
            eprintln!("perfy-broker --console: {e}");
            return 1;
        }
    };
    let client = parsed.client_sid.clone().unwrap_or_else(|| me.clone());
    let pipe = ServerConfig {
        name: parsed.pipe.clone(),
        sddl: pipe_sddl(&me, &client),
        client_sid: client,
        build_id: perfy_wire::BUILD_ID.to_owned(),
    };
    let machine = RealMachine {
        source: Source::Rmsdk,
        sdk: SdkSource::Fixed(parsed.rmsdk_dir.clone()),
        store: Box::new(MemoryStore::default()),
        notices: Notices::log(None),
        config: None,
    };
    let pawnio = RealMachine {
        source: Source::Pawnio,
        sdk: SdkSource::Fixed(parsed.pawnio_dir.clone()),
        store: Box::new(MemoryStore::default()),
        notices: Notices::log(None),
        config: None,
    };
    let broker = match Broker::start(pipe, machine, pawnio, Timings::PRODUCTION, None) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("perfy-broker --console: {e}");
            return 1;
        }
    };
    println!("perfy-broker: serving \\\\.\\pipe\\{}", parsed.pipe);
    let mut feed = ConsoleFeed::new(Arc::clone(&broker.hub));
    let lines = watch_lines(
        std::io::BufReader::new(std::io::stdin()),
        parsed.duration_s.is_none(),
    );
    let end = parsed
        .duration_s
        .map(|s| Instant::now() + Duration::from_secs(s));
    let code = loop {
        if let Some(why) = broker.fatal() {
            eprintln!("perfy-broker: {why}");
            break 1;
        }
        for line in feed.lines(Instant::now()) {
            println!("{line}");
        }
        if end.is_some_and(|e| Instant::now() >= e) {
            break 0;
        }
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(Line::Quit) => break 0,
            Ok(Line::Resume) => broker.resume(),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            // The input ended in a bounded run: the loop keeps its pace without it.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    broker.stop();
    code
}

/// What the console host prints of the hub: one line per status of a helper source,
/// `<source>: <state>[ (<reason>)] <detail>`, and the board lines of [`board_line`], in the hub's order. The
/// statuses come from the hub's subscription, not from its current status: a status the next one replaced
/// before the console read the hub is printed too (BC-293: the PawnIO helper's devices line, which the staged
/// PawnIO batch reads, is published just before Running).
pub struct ConsoleFeed {
    hub: Arc<Hub>,
    /// The current statuses at the subscription, printed first.
    first: Vec<Item>,
    items: super::hub::Subscription,
    /// The last status printed per helper source (a renewed subscription prints a status once).
    last: [Option<Status>; 2],
    printed: Vec<(perfy_wire::broker::BoardGroup, Instant)>,
}

impl ConsoleFeed {
    pub fn new(hub: Arc<Hub>) -> ConsoleFeed {
        let (first, items) = hub.subscribe();
        ConsoleFeed {
            hub,
            first,
            items,
            last: [None, None],
            printed: Vec::new(),
        }
    }

    /// The lines to print now. A subscription the hub dropped (the console fell behind its queue) is renewed;
    /// the statuses published meanwhile are lost but the current one is printed.
    pub fn lines(&mut self, now: Instant) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            let mut queued = std::mem::take(&mut self.first);
            loop {
                match self.items.try_recv() {
                    Ok(item) => queued.push(item),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        let (first, items) = self.hub.subscribe();
                        self.first = first;
                        self.items = items;
                        break;
                    }
                }
            }
            if queued.is_empty() && self.first.is_empty() {
                return out;
            }
            for item in queued {
                self.line(item, now, &mut out);
            }
        }
    }

    fn line(&mut self, item: Item, now: Instant, out: &mut Vec<String>) {
        match item {
            Item::Status(source, s) => {
                let Some(i) = Source::HELPERS.iter().position(|h| *h == source) else {
                    return;
                };
                if let Some(last) = self.last.get_mut(i)
                    && last.as_ref() != Some(&s)
                {
                    out.push(status_line(source, &s));
                    *last = Some(s);
                }
            }
            Item::Board(_, b) => out.extend(board_line(&b, &mut self.printed, now)),
            Item::Sample(..) => {}
        }
    }
}

/// The console line of status `s` of `source`; a safety stop whose mark is not written says so, since its detail
/// holds the changes only (item 497).
fn status_line(source: Source, s: &Status) -> String {
    let reason = s.reason.map(|r| format!(" ({r:?})")).unwrap_or_default();
    let unwritten = if s.code == perfy_wire::broker::CODE_MARK_NOT_WRITTEN
        && s.reason == Some(perfy_model::status::ReasonCode::UnexpectedSideEffect)
    {
        " [mark not written]"
    } else {
        ""
    };
    format!(
        "{}: {:?}{reason}{unwritten} {}",
        source.name(),
        s.state,
        s.detail
    )
}

/// How often the console host prints one board sample per group.
pub const BOARD_PRINT_EVERY: Duration = Duration::from_secs(10);

/// The console line of board sample `b`, when its group was not printed in the last [`BOARD_PRINT_EVERY`]:
/// `pawnio: <group>: <input>=<value> ...` (only the inputs with a value), or `contended`.
pub fn board_line(
    b: &perfy_wire::broker::BoardSample,
    printed: &mut Vec<(perfy_wire::broker::BoardGroup, Instant)>,
    now: Instant,
) -> Option<String> {
    if printed
        .iter()
        .any(|(g, at)| *g == b.group && now.saturating_duration_since(*at) < BOARD_PRINT_EVERY)
    {
        return None;
    }
    printed.retain(|(g, _)| *g != b.group);
    printed.push((b.group, now));
    let values = if b.contended {
        "contended".to_owned()
    } else {
        b.values
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.map(|v| format!("{i}={v}")))
            .collect::<Vec<_>>()
            .join(" ")
    };
    Some(format!("pawnio: {:?}: {values}", b.group))
}

/// Service-specific exit codes (reported with ERROR_SERVICE_SPECIFIC_ERROR).
pub mod exit {
    /// The broker failed to start or stopped with an error (logged).
    pub const FAILED: u32 = 1;
    /// The token holds a privilege other than SeChangeNotifyPrivilege, or its user is not SYSTEM.
    pub const TOKEN: u32 = 2;
    /// The image is not the installed one or fails the file and ancestor checks.
    pub const IMAGE: u32 = 3;
    /// A process mitigation could not be set.
    pub const MITIGATIONS: u32 = 6;
}

/// `SE_PRIVILEGE_REMOVED`.
const REMOVED: u32 = 0x4;

/// The service's token check: user SYSTEM, no privilege but SeChangeNotifyPrivilege (removed ones aside).
pub fn check_token(user: &str, privileges: &[(String, u32)]) -> Result<(), String> {
    if user != SYSTEM_SID {
        return Err(format!(
            "the broker service runs as SYSTEM only, not as {user}"
        ));
    }
    let extra: Vec<&str> = privileges
        .iter()
        .filter(|(n, a)| !n.eq_ignore_ascii_case(perfy_win::privilege::KEPT) && a & REMOVED == 0)
        .map(|(n, _)| n.as_str())
        .collect();
    if extra.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the service token holds privileges other than {}: {}; the required-privilege list is not the \
             installed one",
            perfy_win::privilege::KEPT,
            extra.join(", ")
        ))
    }
}

/// The image check: `<INSTALL_DIR>\<IMAGE_NAME>`, held, one link, admin-only file and ancestors.
pub fn check_image(image: &std::path::Path) -> Result<(), String> {
    let text = image.to_str().ok_or("the image path is not Unicode")?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let expected = format!(r"{INSTALL_DIR}\{IMAGE_NAME}");
    if !text.eq_ignore_ascii_case(&expected) {
        return Err(format!(
            "the service runs only as {expected}, not from {text}; use the console host for development"
        ));
    }
    let mut held = perfy_win::vendor::HeldFile::open(&expected)
        .map_err(|e| format!("image {expected}: {e}"))?;
    held.check_acl()
        .map_err(|e| format!("image {expected}: {e}"))
}

/// Maps service controls to the broker: stop requests are seen through the core, a resume reaches the
/// supervisor.
struct Controls(std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>);

impl perfy_win::service::ControlHandler for Controls {
    fn control(&self, control: perfy_win::service::Control) -> u32 {
        if let perfy_win::service::Control::Power { event } = control
            && perfy_win::suspend::event_for(event) == Some(perfy_win::suspend::PowerEvent::Resume)
            && let Some(tx) = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
        {
            let _ = tx.send(());
        }
        perfy_win::service::NO_ERROR
    }
}

/// The service's machine of a helper source: its folder and stop from the admin-only settings key, its switch from
/// `config.toml` (item 499; review R499-5: tested, so that the service cannot leave the file unread).
fn service_machine(source: Source, notices: Notices) -> RealMachine {
    let store = match source {
        Source::Pawnio => RegistryStore::production_of(super::settings::PAWNIO_DISABLED_VALUE),
        Source::Rmsdk | Source::Broker => RegistryStore::production(),
    };
    RealMachine {
        source,
        sdk: SdkSource::Settings,
        store: Box::new(store),
        notices,
        config: Some(SwitchFile::production()),
    }
}

fn production(
    core: &perfy_win::service::Core,
    resumes: &std::sync::mpsc::Receiver<()>,
    unmitigated: Option<String>,
) -> u32 {
    // #145: the event source names .NET's message file in the Windows folder; empty (never matching) when the
    // Windows folder cannot be named, so the source is not used (fail closed, TM-39).
    let message_file = perfy_win::eventlog::expected_message_file().unwrap_or_default();
    let refuse = |code: u32, why: String| {
        let text = format!("start refused: {why}");
        eprintln!("perfy-broker: {text}");
        if let Ok(e) = perfy_win::eventlog::EventSource::open(EVENT_SOURCE, &message_file) {
            let _ = e.report(perfy_win::eventlog::Kind::Error, id::ERROR, &text);
        }
        code
    };
    if let Some(why) = unmitigated {
        return refuse(exit::MITIGATIONS, format!("process mitigations: {why}"));
    }
    let token = match perfy_win::process::token_dump() {
        Ok(t) => t,
        Err(e) => {
            return refuse(
                exit::TOKEN,
                format!("the service token cannot be read: {e}"),
            );
        }
    };
    if let Err(why) = check_token(&token.user, &token.privileges) {
        return refuse(exit::TOKEN, why);
    }
    if let Err(why) = check_image(&std::env::current_exe().unwrap_or_default()) {
        return refuse(exit::IMAGE, why);
    }
    let pipe = ServerConfig {
        name: PIPE_NAME.to_owned(),
        sddl: pipe_sddl(SYSTEM_SID, COLLECTOR_SERVICE_SID),
        client_sid: COLLECTOR_SERVICE_SID.to_owned(),
        build_id: perfy_wire::BUILD_ID.to_owned(),
    };
    let notices =
        Notices::log(perfy_win::eventlog::EventSource::open(EVENT_SOURCE, &message_file).ok());
    let machine = service_machine(Source::Rmsdk, notices.clone());
    // Item 217: the helpers run from a copy of this image, so that Windows Installer never finds a helper on a
    // file it replaces; without the copy they run from this image, as before (reported, the sensors unaffected).
    let helper_image = match super::helper_image::production() {
        Ok(image) => Some(image),
        Err(why) => {
            notices.error(&format!(
                "broker: the helpers run from perfy-broker.exe, not from a copy in the helpers folder: {why}; \
                 an upgrade or removal of Perfy will then ask for a restart"
            ));
            None
        }
    };
    let pawnio = service_machine(Source::Pawnio, notices);
    let broker = match Broker::start(pipe, machine, pawnio, Timings::PRODUCTION, helper_image) {
        Ok(b) => b,
        Err(e) => return refuse(exit::FAILED, e),
    };
    core.running();
    let code = loop {
        if core.stop_request().requested() {
            break 0;
        }
        if let Some(why) = broker.fatal() {
            eprintln!("perfy-broker: {why}");
            break exit::FAILED;
        }
        if resumes.recv_timeout(Duration::from_millis(200)).is_ok() {
            broker.resume();
        }
    };
    broker.stop();
    code
}

/// The controls the service accepts: stop, shutdown, preshutdown (the installer's 10 s timeout) and power
/// events, without which the SCM never delivers `PBT_APMRESUMEAUTOMATIC` and the helper is not re-initialised
/// after a resume (the staged post-install check reads `CanHandlePowerEvent`).
pub const ACCEPTED_CONTROLS: u32 = perfy_win::service::ACCEPT_STOP
    | perfy_win::service::ACCEPT_SHUTDOWN
    | perfy_win::service::ACCEPT_PRESHUTDOWN
    | perfy_win::service::ACCEPT_POWEREVENT;

/// `perfy-broker --service`: returns the process exit code (0 after the service stopped; 1063 outside the
/// SCM; 1 for another dispatcher failure). `unmitigated`: why the process mitigations failed, if they did.
pub fn service(unmitigated: Option<String>) -> i32 {
    let (tx, rx) = std::sync::mpsc::channel();
    let handler = Arc::new(Controls(std::sync::Mutex::new(Some(tx))));
    let accepted = ACCEPTED_CONTROLS;
    let body: perfy_win::service::Body =
        Box::new(move |core: &perfy_win::service::Core| production(core, &rx, unmitigated));
    match perfy_win::service::run_with(SERVICE_NAME, accepted, handler, body) {
        Ok(_) => 0,
        Err(e) => {
            if e.code().map(|(_, c)| c)
                == Some(perfy_win::service::ERROR_FAILED_SERVICE_CONTROLLER_CONNECT)
            {
                eprintln!(
                    "perfy-broker --service: not started by the service control manager (error 1063). --service \
                     runs only as the installed service PerfyBroker; for development use --console --pipe <name>"
                );
                1063
            } else {
                eprintln!("perfy-broker --service: the service dispatcher failed: {e}");
                1
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Item 499: each source reads its own switch; the service's machine reads its file only when SYSTEM and
    /// Administrators alone may change it (a file of the test user is refused), and the console host's, which has
    /// none, is never turned off.
    #[test]
    fn the_service_reads_its_switch_from_an_admin_only_file_only() {
        assert_eq!(vendor_of(Source::Pawnio), Vendor::PawnIo);
        assert_eq!(vendor_of(Source::Rmsdk), Vendor::RyzenMasterSdk);
        let me = perfy_win::token::process_user_sid().unwrap();
        let dir = perfy_testkit::TestDir::new("broker-host-switch");
        let path = dir.join("config.toml").to_str().unwrap().to_owned();
        let mut sd =
            perfy_win::sddl::SecurityDescriptor::from_sddl(&format!("O:{me}D:P(A;;FA;;;{me})"))
                .unwrap();
        perfy_win::fsobj::create_file(
            &path,
            &mut sd,
            b"config_version = 1\n[vendors]\npawnio = \"off\"\n",
        )
        .unwrap();
        let machine = |config| RealMachine {
            source: Source::Pawnio,
            sdk: SdkSource::Fixed(None),
            store: Box::new(MemoryStore::default()),
            notices: Notices::log(None),
            config,
        };
        let file = SwitchFile {
            path: Box::leak(path.into_boxed_str()),
            ..SwitchFile::production()
        };
        let e = machine(Some(file)).switch().unwrap_err();
        assert!(e.contains("not admin-only"), "{e}");
        assert_eq!(machine(None).switch(), Ok(VendorMode::Auto));
        // Review R499-5: both machines of the service read the production file.
        for source in [Source::Rmsdk, Source::Pawnio] {
            let m = service_machine(source, Notices::log(None));
            let file = m.config.as_ref().expect("the service reads config.toml");
            assert_eq!(file.path, super::super::settings::CONFIG_FILE, "{source:?}");
            let production: SwitchRead = read_admin_only;
            assert!(std::ptr::fn_addr_eq(file.read, production), "{source:?}");
        }
    }

    /// Review R499-1: a read that another process holds (an open without sharing, an oplock) costs the supervisor at
    /// most the wait: the call is an error, the next call waits for the same read instead of starting another, and
    /// the read's result counts once it ends.
    #[test]
    fn a_held_read_of_the_switch_costs_at_most_its_wait() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static READS: AtomicU32 = AtomicU32::new(0);
        fn slow(_: &'static str, _: Vendor) -> Result<VendorMode, String> {
            READS.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(3000));
            Ok(VendorMode::Off)
        }
        let mut file = SwitchFile {
            path: "held.toml",
            read: slow,
            pending: None,
        };
        let wait = Duration::from_millis(200);
        let t0 = Instant::now();
        let e = file.switch(Vendor::PawnIo, wait).unwrap_err();
        assert!(e.contains("did not end within 200 ms"), "{e}");
        assert!(
            t0.elapsed() < Duration::from_millis(2500),
            "{:?}",
            t0.elapsed()
        );
        assert!(file.switch(Vendor::PawnIo, wait).is_err());
        assert_eq!(
            file.switch(Vendor::PawnIo, Duration::from_secs(10)),
            Ok(VendorMode::Off)
        );
        assert_eq!(
            READS.load(Ordering::SeqCst),
            1,
            "one read for the three calls"
        );
    }

    /// Item 497 (review finding 1): the stop's detail holds the changes only, so the console line marks a stop whose
    /// registry value is not written by its code; the written stop has no mark.
    #[test]
    fn the_console_line_marks_a_stop_not_written() {
        use perfy_model::status::ReasonCode;
        use perfy_wire::broker::{CODE_MARK_NOT_WRITTEN, State};
        let stop = |code| {
            Status::new(
                State::Disabled,
                Some(ReasonCode::UnexpectedSideEffect),
                code,
                "new service X",
            )
        };
        assert_eq!(
            status_line(Source::Pawnio, &stop(CODE_MARK_NOT_WRITTEN)),
            "pawnio: Disabled (UnexpectedSideEffect) [mark not written] new service X"
        );
        assert_eq!(
            status_line(Source::Pawnio, &stop(0)),
            "pawnio: Disabled (UnexpectedSideEffect) new service X"
        );
    }

    /// HRS-5: the chip IDs event is an Information event of its own id (4), never of the state events' id (1),
    /// whose newest text per source the staged checks read as the source's state; the state event keeps its id.
    #[test]
    fn the_chip_ids_event_has_its_own_id_and_the_state_event_keeps_its_own() {
        use std::sync::{Arc, Mutex};
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let mut machine = RealMachine {
            source: Source::Pawnio,
            sdk: SdkSource::Fixed(None),
            store: Box::new(super::super::settings::MemoryStore::default()),
            notices: Notices::from_fn(move |kind, id, text| {
                sink.lock().unwrap().push((kind, id, text.to_owned()));
            }),
            config: None,
        };
        machine.chip_ids_event("pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none");
        machine.info_event("pawnio: Running after a passed side-effect check (modules=1)");
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (
                    perfy_win::eventlog::Kind::Information,
                    4,
                    "pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none".to_owned()
                ),
                (
                    perfy_win::eventlog::Kind::Information,
                    1,
                    "pawnio: Running after a passed side-effect check (modules=1)".to_owned()
                )
            ]
        );
    }

    /// Item 473: the held-bus event is an Information event of its own id (5), neither the state events' (1), whose
    /// newest text per source the staged checks read as the source's state, nor the chip IDs' (4), whose newest text
    /// the hardware report parses.
    #[test]
    fn the_bus_held_event_has_its_own_id() {
        use std::sync::{Arc, Mutex};
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let mut machine = RealMachine {
            source: Source::Pawnio,
            sdk: SdkSource::Fixed(None),
            store: Box::new(super::super::settings::MemoryStore::default()),
            notices: Notices::from_fn(move |kind, id, text| {
                sink.lock().unwrap().push((kind, id, text.to_owned()));
            }),
            config: None,
        };
        let text = "pawnio: the ISA bus (Super I/O) is held after 5 failed cycles in a row, until the next \
                    start or resume: simulated module error";
        machine.bus_held_event(text);
        assert_eq!(
            *seen.lock().unwrap(),
            [(perfy_win::eventlog::Kind::Information, 5, text.to_owned())]
        );
    }

    /// SG5-F13: the end of standard input quits an unbounded console run, and only ends the watch of a run
    /// bounded by `--duration-s`; the commands before it are delivered either way.
    #[test]
    fn the_end_of_input_quits_only_an_unbounded_run() {
        let recv = |end_quits: bool| -> Vec<Line> {
            let rx = watch_lines(
                std::io::Cursor::new(
                    b"resume
noise
"
                    .to_vec(),
                ),
                end_quits,
            );
            let mut got = Vec::new();
            while let Ok(l) = rx.recv_timeout(Duration::from_secs(10)) {
                got.push(l);
            }
            got
        };
        assert_eq!(recv(true), [Line::Resume, Line::Quit]);
        assert_eq!(recv(false), [Line::Resume]);
    }

    /// M4b.6: the broker announces power events (resume re-initialisation), preshutdown, stop and shutdown,
    /// and nothing else (no parameter or session-change control).
    #[test]
    fn the_service_accepts_power_events_and_the_stop_controls_only() {
        use perfy_win::service::{
            ACCEPT_PARAMCHANGE, ACCEPT_POWEREVENT, ACCEPT_PRESHUTDOWN, ACCEPT_SESSIONCHANGE,
            ACCEPT_SHUTDOWN, ACCEPT_STOP,
        };
        for needed in [
            ACCEPT_STOP,
            ACCEPT_SHUTDOWN,
            ACCEPT_PRESHUTDOWN,
            ACCEPT_POWEREVENT,
        ] {
            assert_ne!(ACCEPTED_CONTROLS & needed, 0, "{needed:#x}");
        }
        for refused in [ACCEPT_PARAMCHANGE, ACCEPT_SESSIONCHANGE] {
            assert_eq!(ACCEPTED_CONTROLS & refused, 0, "{refused:#x}");
        }
        assert_eq!(
            ACCEPTED_CONTROLS,
            ACCEPT_STOP | ACCEPT_SHUTDOWN | ACCEPT_PRESHUTDOWN | ACCEPT_POWEREVENT
        );
    }

    #[test]
    fn console_arguments_are_checked() {
        let a = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let name = "perfy-test-01234567-89ab-cdef-0123-456789abcdef";
        let ok = parse_console(&a(&["--pipe", name, "--duration-s", "5"])).unwrap();
        assert_eq!((ok.pipe.as_str(), ok.duration_s), (name, Some(5)));
        let p = parse_console(&a(&[
            "--pipe",
            name,
            "--pawnio-dir",
            r"C:\Program Files\PawnIO",
        ]))
        .unwrap();
        assert_eq!(p.pawnio_dir.as_deref(), Some(r"C:\Program Files\PawnIO"));
        for bad in [
            a(&[]),
            a(&["--pipe", "Perfy.Broker.v1"]),
            a(&["--pipe", "perfy.broker.v1"]),
            a(&["--pipe", "other"]),
            a(&["--pipe", name, "--pipe", name]),
            a(&["--pipe", name, "--client-sid", "SY"]),
            a(&["--pipe", name, "--rmsdk-dir", r"C:\SDK"]),
            a(&["--pipe", name, "--pawnio-dir", r"\\server\PawnIO"]),
            a(&[
                "--pipe",
                name,
                "--pawnio-dir",
                r"C:\P",
                "--pawnio-dir",
                r"C:\P",
            ]),
            a(&["--pipe", name, "--duration-s", "0"]),
            a(&["--pipe", name, "--bogus", "1"]),
            a(&["--pipe"]),
        ] {
            assert!(parse_console(&bad).is_err(), "{bad:?}");
        }
        assert_eq!(check_console_pipe("perfy-dev-4242-0123abcd"), Ok(()));
    }

    /// TM-33: SYSTEM with SeChangeNotifyPrivilege only; anything else is refused.
    #[test]
    fn the_service_token_must_be_system_with_change_notify_only() {
        let p = |v: &[(&str, u32)]| {
            v.iter()
                .map(|(n, a)| ((*n).to_owned(), *a))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            check_token(SYSTEM_SID, &p(&[("SeChangeNotifyPrivilege", 3)])),
            Ok(())
        );
        assert_eq!(
            check_token(
                SYSTEM_SID,
                &p(&[
                    ("SeChangeNotifyPrivilege", 3),
                    ("SeImpersonatePrivilege", REMOVED)
                ])
            ),
            Ok(())
        );
        let e = check_token(SYSTEM_SID, &p(&[("SeImpersonatePrivilege", 3)])).unwrap_err();
        assert!(e.contains("SeImpersonatePrivilege"), "{e}");
        assert!(check_token(COLLECTOR_SERVICE_SID, &[]).is_err());
    }

    #[test]
    fn the_service_image_must_be_the_installed_one() {
        let e = check_image(&std::env::current_exe().unwrap()).unwrap_err();
        assert!(e.contains("console host"), "{e}");
    }

    /// The console host prints one line per group every ten seconds, the inputs that have a value.
    #[test]
    fn board_lines_are_printed_per_group_at_most_every_ten_seconds() {
        use perfy_wire::broker::{BoardGroup, BoardSample};
        let mut printed = Vec::new();
        let t = Instant::now();
        let cpu = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5), None, Some(44.0)]);
        assert_eq!(
            board_line(&cpu, &mut printed, t).as_deref(),
            Some("pawnio: CpuTemperature: 0=48.5 2=44")
        );
        assert_eq!(
            board_line(&cpu, &mut printed, t + Duration::from_secs(5)),
            None
        );
        let busy = BoardSample::contended(BoardGroup::DimmTemperature);
        assert_eq!(
            board_line(&busy, &mut printed, t + Duration::from_secs(5)).as_deref(),
            Some("pawnio: DimmTemperature: contended")
        );
        assert!(board_line(&cpu, &mut printed, t + Duration::from_secs(10)).is_some());
    }

    /// BC-293: every status published is printed in its order, also one that a later status replaced before the
    /// console read the hub: the staged PawnIO batch of 2026-10-09 lost the helper's devices line, which the
    /// supervisor published just before Running (the console host printed the current status every 100 ms).
    #[test]
    fn every_published_status_is_printed_in_order() {
        use perfy_wire::broker::State;
        let hub = Arc::new(Hub::default());
        let settle = "waiting for the services to settle after the broker started";
        hub.status(
            Source::Pawnio,
            Status::new(State::Starting, None, 0, settle),
        );
        let mut feed = ConsoleFeed::new(Arc::clone(&hub));
        assert_eq!(
            feed.lines(Instant::now()),
            [format!("pawnio: Starting {settle}")]
        );
        for detail in [
            "starting the helper",
            "PawnIOLib loaded and audited (24 modules)",
            "detecting the devices",
            "devices io=D592@0A20 ccd=2 dimm=51,53",
        ] {
            hub.status(
                Source::Pawnio,
                Status::new(State::Starting, None, 0, detail),
            );
        }
        hub.status(Source::Pawnio, Status::new(State::Running, None, 0, ""));
        assert_eq!(
            feed.lines(Instant::now()),
            [
                "pawnio: Starting starting the helper",
                "pawnio: Starting PawnIOLib loaded and audited (24 modules)",
                "pawnio: Starting detecting the devices",
                "pawnio: Starting devices io=D592@0A20 ccd=2 dimm=51,53",
                "pawnio: Running ",
            ]
        );
    }

    /// BC-293: a console that fell behind (the hub dropped its subscription) subscribes again and prints the
    /// current status, once.
    #[test]
    fn a_dropped_subscription_is_renewed_with_the_current_status() {
        use perfy_wire::broker::{BoardGroup, BoardSample, State};
        let hub = Arc::new(Hub::default());
        let mut feed = ConsoleFeed::new(Arc::clone(&hub));
        let cpu = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
        for qpc in 0..=u64::try_from(super::super::hub::SUBSCRIBER_QUEUE).unwrap() {
            hub.board(qpc, Box::new(cpu.clone()));
        }
        hub.status(Source::Pawnio, Status::new(State::Running, None, 0, ""));
        let t = Instant::now();
        assert_eq!(
            feed.lines(t),
            ["pawnio: CpuTemperature: 0=48.5", "pawnio: Running "]
        );
        hub.status(Source::Rmsdk, Status::new(State::Starting, None, 0, "x"));
        assert_eq!(feed.lines(t), ["rmsdk: Starting x"]);
    }

    /// M9.6: the broker's bus-mutex descriptor grants wait and release to SYSTEM and Administrators only, and the
    /// three names are the production ones.
    #[test]
    fn the_bus_mutex_descriptor_is_system_and_administrators_only() {
        let sd = perfy_win::sddl::SecurityDescriptor::from_sddl(BUS_MUTEX_SDDL).unwrap();
        let d = perfy_win::secdesc::parse(sd.bytes()).unwrap();
        let dacl = d.dacl.unwrap();
        let sids: Vec<_> = dacl.iter().map(|a| a.sid.clone().unwrap()).collect();
        assert_eq!(sids, ["S-1-5-18", "S-1-5-32-544"]);
        assert!(dacl.iter().all(|a| a.mask == 0x001F_0001));
    }

    /// DEC-107 D3 B: the PCI mutex exists for the rmsdk helper also when PawnIO is not configured (before D3 B
    /// the broker created no mutex then, and the helper could not hold it).
    #[test]
    fn the_rmsdk_helper_gets_the_pci_mutex_without_pawnio() {
        use super::super::pawnio_calls::Bus;
        assert_eq!(mutex_buses(false, true), [Bus::Pci]);
        assert_eq!(mutex_buses(true, false), Bus::ALL);
        assert_eq!(mutex_buses(true, true), Bus::ALL);
        assert!(mutex_buses(false, false).is_empty());
    }

    /// The driver pre-flight on this machine is read-only and gives a reason when it fails; a missing service
    /// is `does not exist`.
    #[test]
    fn a_missing_driver_service_fails_the_preflight() {
        let e = driver_preflight("PerfyNoSuchDriver0f3a", &RMSDK.driver_sha256).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");
    }
}
