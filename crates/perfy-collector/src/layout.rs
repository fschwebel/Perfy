//! Where a host keeps its files and how it is driven: the console host (`--console`, architecture.md §5) and the
//! service (`--service`, architecture.md §3.1) run the same host code ([`crate::host::run_with`]) on different
//! layouts.
//!
//! | | console host | service |
//! |---|---|---|
//! | data directory | `--data-dir`, created if missing | `C:\ProgramData\Perfy\data`, never created |
//! | `config.toml` | next to the database, plain read | `C:\ProgramData\Perfy\config.toml`, admin-only check |
//! | log folder | `<data-dir>\logs`, created if missing | `C:\ProgramData\Perfy\logs`, never created |
//! | suspend and resume | `PowerRegisterSuspendResumeNotification` | SERVICE_CONTROL_POWEREVENT through the commands |
//! | commands | standard input | the SCM control handler ([`crate::service`]) |
//! | UI pipe | `--pipe perfy-dev-*` or `perfy-test-*`, owned by the user | `Perfy.Ui.v1`, owned by `NT SERVICE\Perfy` |
//!
//! The service's tree is created by the installer and only verified by the service (architecture.md §4).

use crate::config_file::Access;
use crate::datadir::Mode;
use crate::ipc::PipeSpec;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Which host runs: it names the host in its log records and status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Console,
    Service,
}

impl HostKind {
    pub fn label(self) -> &'static str {
        match self {
            HostKind::Console => "console host",
            HostKind::Service => "service",
        }
    }
}

/// The files and event sources of one host.
#[derive(Debug)]
pub struct Layout {
    pub kind: HostKind,
    /// Whether a missing data directory is created.
    pub data_mode: Mode,
    /// `config.toml`; `None`: next to the database.
    pub config: Option<PathBuf>,
    /// How `config.toml` is opened and checked.
    pub config_access: Access,
    /// The pipe served; `None`: the console host's `--pipe`, if any.
    pub pipe: Option<PipeSpec>,
    /// The log folder; `None`: `logs` next to the database.
    pub log_dir: Option<PathBuf>,
    /// Whether a missing log folder is created.
    pub create_log_dir: bool,
    /// Whether the runtime registers its own suspend and resume notifications; the service gets them as
    /// SCM power events instead.
    pub os_power: bool,
    /// Signalled after each suspend command was handled (the SCM handler waits for it).
    pub suspend_ack: Option<std::sync::Arc<SuspendAck>>,
    /// How long the stop waits for the pipe's connections and queries after the final flush (BC-67).
    pub stop_wait: Duration,
    /// The agents' registry (M4a): with one, the service serves the agent pipe and a console pipe the agent
    /// message set; the agent providers read it.
    pub agents: Option<std::sync::Arc<crate::agent_hub::AgentHub>>,
    /// The PresentMon capture whose target the online classifier sets (M8; the service with the FrameTiming
    /// feature). `None`: no capture, or one with a fixed target (the console host's `--frame-target`).
    pub frame_timing: Option<std::sync::Arc<perfy_collect::frametiming::supervisor::FrameTiming>>,
    /// The wall-clock interval of the writer thread's maintenance passes after the one at start
    /// ([`crate::store_thread::MAINTENANCE_EVERY`]; the tests pass their own). A replay at maximum speed runs the pass
    /// at start only (BC-2890).
    pub maintenance_every: Duration,
    /// Starts the writer thread ([`crate::store_thread::spawn_with`]; a test gives one that fails, because a thread spawn
    /// cannot be made to fail for real, BC-2917).
    pub store_spawn: crate::store_thread::Spawn,
    /// Whether recording is stopped from Settings (#88): shared with the broker client, which holds no connection
    /// meanwhile; the host sets it from the settings file at start and the pipe's `SetRecording` changes it. It
    /// starts not yet known (stopped, S6-L1), so no broker connection is made before the file is read.
    pub recording: crate::settings_control::RecordingSwitch,
    /// How often the host looks at what it can only poll: its `should_stop` flag (Ctrl+C on the console), a
    /// replay's end, a part that stopped. `None`: the stop arrives as a command (the service), and the host loop
    /// waits for a command or for its next deadline (item 255, P-F03).
    pub stop_poll: Option<Duration>,
    /// G-01: the link of the System-log source ([`crate::system_log`]): the host gives it the writer's sender and the
    /// reader's stored position once the writer thread runs. `None`: no such source (a replay, the synthetic source).
    pub system_log: Option<crate::system_log::Link>,
    /// The inventory thread's read of the machine with the native source ([`perfy_collect::inventory::snapshot`]; a
    /// test gives its own, so that it counts the snapshots without the machine's slow reads).
    pub inventory_read: crate::runtime::InventoryRead,
}

/// The default [`Layout::stop_wait`]: with the runtime stop and the flush it stays well within the service's
/// 10 s preshutdown time (`perfy_win::service::WAIT_HINT_MS`).
pub const STOP_WAIT: Duration = crate::ipc::STOP_WAIT;

impl Layout {
    /// The console host: everything next to the database, created when missing.
    pub fn console() -> Layout {
        Layout {
            kind: HostKind::Console,
            data_mode: Mode::Create,
            config: None,
            config_access: Access::Plain,
            pipe: None,
            log_dir: None,
            create_log_dir: true,
            os_power: true,
            suspend_ack: None,
            stop_wait: STOP_WAIT,
            agents: None,
            frame_timing: None,
            maintenance_every: crate::store_thread::MAINTENANCE_EVERY,
            store_spawn: crate::store_thread::spawn_with,
            recording: crate::settings_control::RecordingSwitch::until_known(),
            stop_poll: Some(crate::host::STOP_POLL),
            system_log: None,
            inventory_read: perfy_collect::inventory::snapshot,
        }
    }

    /// The service on the tree `paths`: nothing is created; power events come from the SCM.
    pub fn service(paths: &ServicePaths, suspend_ack: std::sync::Arc<SuspendAck>) -> Layout {
        Layout {
            kind: HostKind::Service,
            data_mode: Mode::Existing,
            config: Some(paths.config()),
            config_access: Access::service(),
            pipe: None,
            log_dir: Some(paths.logs()),
            create_log_dir: false,
            os_power: false,
            suspend_ack: Some(suspend_ack),
            stop_wait: STOP_WAIT,
            agents: None,
            frame_timing: None,
            maintenance_every: crate::store_thread::MAINTENANCE_EVERY,
            store_spawn: crate::store_thread::spawn_with,
            recording: crate::settings_control::RecordingSwitch::until_known(),
            stop_poll: None,
            system_log: None,
            inventory_read: perfy_collect::inventory::snapshot,
        }
    }

    /// The configuration file for the database `db_path`.
    pub fn config_path(&self, db_path: &Path) -> PathBuf {
        self.config
            .clone()
            .unwrap_or_else(|| db_path.with_file_name(crate::config_file::FILE_NAME))
    }

    /// The log folder for the database `db_path`.
    pub fn log_dir(&self, db_path: &Path) -> PathBuf {
        self.log_dir
            .clone()
            .unwrap_or_else(|| db_path.with_file_name(crate::logging::LOG_DIR))
    }
}

/// The installed service's tree under one root (`C:\ProgramData\Perfy` in production; tests use a scratch
/// folder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePaths {
    pub root: PathBuf,
}

/// The production root of the service's data (architecture.md §4).
pub const PROGRAMDATA_ROOT: &str = r"C:\ProgramData\Perfy";
/// Sub-folder of the database.
pub const DATA_DIR: &str = "data";

impl ServicePaths {
    pub fn production() -> ServicePaths {
        ServicePaths {
            root: PathBuf::from(PROGRAMDATA_ROOT),
        }
    }

    pub fn data(&self) -> PathBuf {
        self.root.join(DATA_DIR)
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join(crate::logging::LOG_DIR)
    }

    pub fn config(&self) -> PathBuf {
        self.root.join(crate::config_file::FILE_NAME)
    }
}

/// Counts handled suspend commands, so that the SCM handler can hold a suspend until the host flushed.
#[derive(Debug, Default)]
pub struct SuspendAck {
    count: Mutex<u64>,
    changed: Condvar,
}

impl SuspendAck {
    /// The number of suspends handled so far.
    pub fn count(&self) -> u64 {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Called by the host after a suspend command.
    pub fn ack(&self) {
        let mut n = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        *n = n.saturating_add(1);
        self.changed.notify_all();
    }

    /// Waits until more than `seen` suspends were handled, at most `timeout`; true if one was.
    pub fn wait_beyond(&self, seen: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut n = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        while *n <= seen {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            n = self
                .changed
                .wait_timeout(n, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn the_service_tree_is_fixed_and_never_created() {
        let paths = ServicePaths::production();
        let l = Layout::service(&paths, Arc::new(SuspendAck::default()));
        let db = paths.data().join(crate::datadir::DB_FILE);
        assert_eq!(db, Path::new(r"C:\ProgramData\Perfy\data\perfy.db"));
        assert_eq!(
            l.config_path(&db),
            Path::new(r"C:\ProgramData\Perfy\config.toml")
        );
        assert_eq!(l.log_dir(&db), Path::new(r"C:\ProgramData\Perfy\logs"));
        assert_eq!(
            (l.data_mode, l.create_log_dir, l.os_power),
            (Mode::Existing, false, false)
        );
        let c = Layout::console();
        let db = Path::new(r"C:\dev\data\perfy.db");
        assert_eq!(c.config_path(db), Path::new(r"C:\dev\data\config.toml"));
        assert_eq!(c.log_dir(db), Path::new(r"C:\dev\data\logs"));
        assert_eq!((c.data_mode, c.os_power), (Mode::Create, true));
    }

    #[test]
    fn a_suspend_ack_wakes_the_waiter_and_a_missing_one_times_out() {
        let ack = Arc::new(SuspendAck::default());
        assert!(!ack.wait_beyond(0, Duration::from_millis(30)));
        let seen = ack.count();
        let signaller = {
            let ack = Arc::clone(&ack);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                ack.ack();
            })
        };
        assert!(ack.wait_beyond(seen, Duration::from_secs(10)));
        signaller.join().expect("signaller");
        assert_eq!(ack.count(), 1);
    }
}
