//! What the UI checks and does on this machine itself, as the signed-in user and never elevated (docs/design/ui.md
//! §1 and §3.8): starting the installed agent when the collector reports `NoAgentInSession`, the trust state of the
//! AMD runtimes the agent loads (SG3a D1, DEC-101: the assessment `perfy-collector doctor` makes, without loading
//! them and without the signer step, which the agent performs before it loads one), and whether the PawnIO device
//! opens for this account (TM-59, DEC-105 item 2: an open that is refused, as `doctor` does; a window whose account
//! the device always admits, SYSTEM or an enabled Administrators group, does not open it, BC-2401); and the redacted
//! report the Hardware support card writes to the Documents folder and shows in Explorer (HW-REPORT-BUTTON).
//!
//! The window uses [`SystemLocal`], whose checks run on a worker thread ([`Local::facts_job`], UIR-41); tests and
//! screenshots inject [`FixedLocal`], so no test starts a program, reads System32, opens a device or writes a file.

use crate::ui::agent_session::AgentSession;
use perfy_win::exposure::Exposure;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The installed agent: the path of the installer's fixed HKLM Run value (`installer/perfy.wxs`).
pub const AGENT_EXE: &str = r"C:\Program Files\Perfy\perfy-agent.exe";
/// The install folder, the agent's working folder.
pub const INSTALL_DIR: &str = r"C:\Program Files\Perfy";
/// The arguments of the Run value: the supervisor, which starts and restarts the worker.
pub const AGENT_ARGS: [&str; 1] = ["--supervise"];
/// The arguments of the window's starts (Start buttons, AGENT-AUTOSTART, RS-5): the Run value's and `--replace`
/// (AGENT-UPGRADE, item 207). The window starts the agent only while the service lists none in this session, so an
/// agent that runs then is not working (one an MSI upgrade left running, R13-F01): the new supervisor asks it to
/// close and takes its place.
pub const AGENT_START_ARGS: [&str; 2] = ["--supervise", "--replace"];
/// The agent's exit codes the window explains (`perfy-agent` `main.rs`, module `exit`; `REFUSED` was 3 until item
/// 292 follow-up review I-8, the code of the C runtime's `abort`, which the window now reports as a code).
pub const AGENT_EXIT_REFUSED: u32 = 5;
pub const AGENT_EXIT_ALREADY_RUNNING: u32 = 4;
/// The key of the installer's Run value, under `HKEY_LOCAL_MACHINE`.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The name of the installer's Run value (`installer/perfy.wxs`), also the name Windows' Startup apps records.
pub const RUN_VALUE: &str = "Perfy";
/// Where Windows' Startup apps (Settings, Task Manager) records a Run value turned off or on, under
/// `HKEY_LOCAL_MACHINE` and `HKEY_CURRENT_USER`: a binary value whose first byte is odd while it is off.
pub const STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Whether the agent starts at sign-in (AGENT-AUTOSTART, DEC-180): the Run value is there (`run`) and neither of
/// Windows' Startup apps records (`approvals`, HKLM's and HKCU's) turns it off. A record is off when its first byte
/// is odd, or empty; a missing record leaves it on (the default). A read that failed counts as off, so that the
/// window then starts nothing by itself.
pub fn starts_at_sign_in(
    run: Result<bool, String>,
    approvals: &[Result<Option<Vec<u8>>, String>],
) -> bool {
    run == Ok(true)
        && approvals.iter().all(|a| match a {
            Ok(None) => true,
            Ok(Some(data)) => data.first().is_some_and(|b| b & 1 == 0),
            Err(_) => false,
        })
}

/// Whether the UI may offer to start the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentOffer {
    /// The installed agent exists and this window is not elevated.
    Available,
    /// No `perfy-agent.exe` in the install folder.
    NotInstalled,
    /// This window runs elevated: the agent never runs elevated (it refuses), so it is not offered.
    Elevated,
    /// This window runs as the built-in Administrator account (RID 500) without a split token: every program of
    /// that account runs elevated, so no window of it can start the agent (T4-UI).
    BuiltinAdministrator,
    /// The token could not be read.
    Unknown(String),
}

impl AgentOffer {
    /// Why the agent cannot be started from this window, as one clause for the screen, which follows a colon
    /// ("The agent did not start: ...", the "Agent start" value of About), so it starts in lower case;
    /// `None` when it can. The Debug name of the variant never reaches the window (BC-157).
    pub fn refusal(&self) -> Option<String> {
        match self {
            AgentOffer::Available => None,
            // Item 496 (W-14): the agent is part of Perfy's core feature (installer/perfy.wxs), so a missing one is
            // a damaged installation, which the setup's Repair restores.
            AgentOffer::NotInstalled => Some(format!(
                "perfy-agent.exe is missing from {INSTALL_DIR}; to restore it, {}",
                crate::ui::source_names::REPAIR_PERFY
            )),
            AgentOffer::Elevated => Some(
                "this window runs as administrator and the agent never runs elevated: open Perfy from a standard \
                 window to start it"
                    .to_owned(),
            ),
            AgentOffer::BuiltinAdministrator => Some(
                "this account (the built-in Administrator) runs every program as administrator, and the agent \
                 never runs elevated: sign in with a standard account to start it"
                    .to_owned(),
            ),
            AgentOffer::Unknown(e) => Some(format!("cannot read this window's rights: {e}")),
        }
    }
}

/// `TOKEN_ELEVATION_TYPE` `TokenElevationTypeDefault`: the token has no linked token (no split by User Account
/// Control), so every program of the account runs with the same rights.
const ELEVATION_TYPE_DEFAULT: i32 = 1;

/// Whether `sid` is the built-in Administrator account of a computer or domain: `S-1-5-21-<authority>-500` (the
/// well-known relative ID 500, `DOMAIN_USER_RID_ADMIN`).
pub fn is_builtin_administrator(sid: &str) -> bool {
    sid.strip_prefix("S-1-5-21-")
        .and_then(|rest| rest.rsplit_once('-'))
        .is_some_and(|(authority, rid)| !authority.is_empty() && rid == "500")
}

/// An AMD display-driver runtime as the agent would accept it (`perfy_model::amd_runtime`), checked without
/// loading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    /// Not in System32 (no AMD display driver).
    Missing,
    /// An audited build, with its version.
    Audited(String),
    /// A build of the audited branch within the version window, not an audited one.
    Unaudited(String),
    /// Refused (link rule, folder rights, version or window): the agent's AMD sources are off.
    Refused(String),
}

/// The NVIDIA runtime `nvml.dll` as this window reads it (HR-5): its file version, without loading it and without
/// a trust verdict (the agent's signer and version range check stays the one that decides, C-D4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NvmlState {
    /// Not in System32 (no NVIDIA display driver, or an old non-DCH driver with it under NVSMI only).
    Missing,
    /// Its file version.
    Read(String),
    /// Not read: why (the link rule, the folder rights, or no version resource).
    Refused(String),
}

/// What the PawnIO line of the local checks says (TM-59, DEC-105 item 2), as `perfy-collector doctor`'s line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PawnioCheck {
    /// The device was opened as this window's account (read and write, closed at once, no I/O control).
    /// `unclassified`: why the account's token could not be read, so the open may have been an administrator's.
    Opened {
        exposure: Exposure,
        unclassified: Option<String>,
    },
    /// BC-2401: not opened, because the device's DACL (`D:P(A;;GA;;;SY)(A;;GA;;;BA)`) admits this account: SYSTEM,
    /// or the Administrators group enabled (a window run as administrator). Its open would succeed whatever the
    /// device's rights are, and read "open to this non-administrator account".
    Privileged,
}

impl PawnioCheck {
    /// The device opened as a classified account.
    pub fn opened(exposure: Exposure) -> PawnioCheck {
        PawnioCheck::Opened {
            exposure,
            unclassified: None,
        }
    }
}

/// The PawnIO line for an account that the shared rule classified (`account`: `Ok(privileged)`, or why the token
/// could not be read; `perfy_win::token::process_is_privileged`): a privileged account does not run `open`; a token
/// that could not be read keeps the open, and the line names the error (doctor's policy, SG5-F08).
pub fn pawnio_check(account: Result<bool, String>, open: impl FnOnce() -> Exposure) -> PawnioCheck {
    match account {
        Ok(true) => PawnioCheck::Privileged,
        Ok(false) => PawnioCheck::opened(open()),
        Err(e) => PawnioCheck::Opened {
            exposure: open(),
            unclassified: Some(e),
        },
    }
}

/// The local facts About (the agent offer) and Components (the vendor runtimes, the PawnIO device) show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFacts {
    pub agent: AgentOffer,
    pub runtimes: Vec<(String, RuntimeState)>,
    pub nvml: NvmlState,
    pub pawnio: PawnioCheck,
    /// What the hardware report reads besides the runtimes (DEC-248).
    pub hw: HardwareLocal,
    /// The data trees setup set aside next to the data folder ([`set_aside_in`], 487).
    pub set_aside: SetAside,
}

/// The data trees setup set aside ([`set_aside_in`]): the newest as full paths, at most [`SET_ASIDE_LISTED`], and how
/// many more there are (R475b-2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetAside {
    pub paths: Vec<String>,
    pub more: usize,
}

/// The local reads of the hardware report that the window's check makes once (DEC-248): the versions of the vendor
/// files (HRS-8) and the Super I/O chip IDs line in the Application log (HRS-5), each `None` until read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HardwareLocal {
    pub files: Option<crate::cli::hwfiles::VendorFiles>,
    pub chips: Option<crate::cli::hwchip::ChipRead>,
}

impl HardwareLocal {
    /// Reads this computer's files and log.
    pub fn read() -> HardwareLocal {
        HardwareLocal {
            files: Some(crate::cli::hwfiles::read()),
            chips: Some(crate::cli::hwchip::read()),
        }
    }
}

/// The folder that holds Perfy's data folder, where setup sets a data tree aside (`C:\ProgramData`, which any
/// user can list).
pub const PROGRAMDATA: &str = r"C:\ProgramData";
/// Most set-aside trees the window names.
pub const SET_ASIDE_LISTED: usize = 8;

/// 487 (R475-F3): the data trees setup set aside in `parent` (`Perfy.quarantine-<UTC>-<hex>`, the shared name
/// rule `perfy_model::datatree`): the newest as full paths in name order, at most [`SET_ASIDE_LISTED`], and how many
/// more there are (R475b-2: before, the lowest names were listed and the others not counted); none when `parent`
/// cannot be listed. Only the names of `parent` are read: a set-aside tree is admin-only, and the window opens
/// nothing in it.
pub fn set_aside_in(parent: &std::path::Path) -> SetAside {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return SetAside::default();
    };
    let names = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned));
    let (found, more) = perfy_model::datatree::quarantine_names(names, SET_ASIDE_LISTED);
    SetAside {
        paths: found
            .into_iter()
            .map(|n| parent.join(n).display().to_string())
            .collect(),
        more,
    }
}

/// A check of the local facts that runs on a worker thread.
pub type FactsJob = Box<dyn FnOnce() -> LocalFacts + Send>;

/// Local checks and the agent start.
pub trait Local {
    /// The facts, read now (System32 files are hashed: the page reads them once and on "Check again").
    fn facts(&self) -> LocalFacts;
    /// The facts as a job for a worker thread when reading them takes time (UIR-41: the System32 hashes), so that
    /// the window keeps drawing; `None`: [`Local::facts`] is quick and runs where it is called.
    fn facts_job(&self) -> Option<FactsJob> {
        None
    }
    /// Starts the installed agent as this user ([`AGENT_START_ARGS`]); returns its process ID.
    fn start_agent(&mut self) -> Result<u32, String>;
    /// The exit code of the agent the last [`Local::start_agent`] started as process `pid`, once it has ended;
    /// `None` while it runs, or when it is not known (item 207: the window says why a start failed).
    fn agent_exit(&mut self, pid: u32) -> Option<u32>;
    /// Whether the agent starts at sign-in ([`starts_at_sign_in`]); the window starts it by itself only then.
    fn agent_starts_at_sign_in(&self) -> bool;
    /// Whether this window's session is the one whose agent the collector counts (item 565): two session queries,
    /// asked at start, at each connection, at each status reply (every 5 s while connected) and just before each
    /// start of the agent, never per frame.
    fn agent_session(&self) -> AgentSession {
        AgentSession::Console
    }
    /// Writes the report `text` as a new file named after `base` in the user's Documents folder (HW-REPORT-BUTTON,
    /// [`crate::ui::report_save::save_new`]: `base.md`, else `base-2.md`, ...; nothing is overwritten).
    fn save_report(
        &mut self,
        base: &str,
        text: &str,
    ) -> Result<crate::ui::report_save::SavedReport, String>;
    /// Opens Explorer on the folder of `path` with the file selected.
    fn show_in_folder(&mut self, path: &str) -> Result<(), String>;
    /// Asks Windows to open `url` in the default browser (item 439: the Hardware support card's issue form; the
    /// window never connects). Only [`perfy_win::helper::HARDWARE_SUPPORT_FORM`] is opened.
    fn open_url(&mut self, url: &str) -> Result<(), String>;
    /// The image names (`ollama.exe`) of the processes `pids`, each looked up by its ID as this user (item 434: the
    /// window names the programs that hold GPU memory, [`crate::ui::gpu_users`]; item 508: at most
    /// [`crate::ui::gpu_users::MAX_PIDS`] lookups, [`crate::ui::gpu_users::names_of`]); a process that is not running
    /// is left out. An error says why no name could be read (an unsupported Windows build); the window then shows
    /// "process <id>".
    fn image_names(&self, pids: &[u64]) -> Result<Vec<(u64, String)>, String>;
    /// Opens Windows Task Manager as this user (NOW-TASK-MANAGER).
    fn open_task_manager(&mut self) -> Result<(), String>;
    /// Change components (211c, DEC-194): opens the installed Perfy's setup (`msiexec /i {ProductCode}`, its
    /// maintenance page) elevated, through Windows' administrator approval, so that its Change components and Remove
    /// with the data run with an administrator's rights. Returns at once; the approval's answer comes later through
    /// [`Local::change_components_outcome`]. An error says why nothing was asked (Perfy not installed by its
    /// package, a setup already being opened).
    fn change_components(&mut self) -> Result<(), String>;
    /// The answer to the last [`Local::change_components`], once: `Ok` when the setup started, `Err` with the reason
    /// (the approval declined) otherwise; `None` while it is not known.
    fn change_components_outcome(&mut self) -> Option<Result<(), String>> {
        None
    }
    /// The accent colour set in Windows (DEC-175), `None` when Windows gives none; read again every few
    /// seconds, so it must be quick.
    fn windows_accent(&self) -> Option<eframe::egui::Color32> {
        None
    }
}

/// The checks of this machine, and the process of the last agent start (its handle, kept to read its exit code).
#[derive(Debug, Default)]
pub struct SystemLocal {
    started: Option<perfy_win::helper::Helper>,
    /// The answer of the elevated setup start under way (211c), from its worker thread.
    setup: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
}

/// How long [`Local::open_url`] waits for Windows to take the address before it says so and returns.
const OPEN_URL_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

/// Why Change components opened nothing: Perfy is not registered by its package on this PC (a development build).
pub const SETUP_NOT_INSTALLED: &str = "Perfy is not installed by its setup on this PC.";
/// The approval of the elevated setup was declined.
pub const SETUP_DECLINED: &str = "the administrator approval was declined.";

/// The offer for a window whose token is `token` (`perfy_win::process::token_dump`, or why it could not be read);
/// `installed` tells whether the installed agent exists, asked only for a window that is not elevated. An elevated
/// token of the built-in Administrator without a split token is [`AgentOffer::BuiltinAdministrator`]; with a split
/// token (Admin Approval Mode for that account) a standard window exists, so it is [`AgentOffer::Elevated`].
pub fn agent_offer_for(
    token: Result<&perfy_win::process::TokenDump, String>,
    installed: impl FnOnce() -> bool,
) -> AgentOffer {
    match token {
        Err(e) => AgentOffer::Unknown(e),
        Ok(t)
            if t.elevated
                && t.elevation_type == ELEVATION_TYPE_DEFAULT
                && is_builtin_administrator(&t.user) =>
        {
            AgentOffer::BuiltinAdministrator
        }
        Ok(t) if t.elevated => AgentOffer::Elevated,
        Ok(_) if installed() => AgentOffer::Available,
        Ok(_) => AgentOffer::NotInstalled,
    }
}

impl SystemLocal {
    fn agent_offer() -> AgentOffer {
        let token = perfy_win::process::token_dump().map_err(|e| e.to_string());
        agent_offer_for(token.as_ref().map_err(Clone::clone), || {
            std::path::Path::new(AGENT_EXE).is_file()
        })
    }
}

impl Local for SystemLocal {
    /// `HKCU\Software\Microsoft\Windows\DWM\AccentColor`, one registry read (DEC-175).
    fn windows_accent(&self) -> Option<eframe::egui::Color32> {
        perfy_win::reg::hkcu_dword(r"Software\Microsoft\Windows\DWM", "AccentColor")
            .ok()
            .flatten()
            .map(crate::ui::accent::from_dwm)
    }

    fn facts(&self) -> LocalFacts {
        LocalFacts {
            agent: SystemLocal::agent_offer(),
            runtimes: amd_runtimes(),
            nvml: nvml_runtime(),
            pawnio: pawnio_check(
                perfy_win::token::process_is_privileged().map_err(|e| e.to_string()),
                || perfy_win::exposure::check(perfy_win::exposure::PAWNIO_DEVICE),
            ),
            hw: HardwareLocal::read(),
            set_aside: set_aside_in(std::path::Path::new(PROGRAMDATA)),
        }
    }

    fn facts_job(&self) -> Option<FactsJob> {
        Some(Box::new(|| SystemLocal::default().facts()))
    }

    fn start_agent(&mut self) -> Result<u32, String> {
        if let Some(why) = SystemLocal::agent_offer().refusal() {
            return Err(why);
        }
        // The Run value's command with `--replace` (item 207), from the install folder, and nothing inherited
        // (BC-2610): through `std::process::Command` the agent got every inheritable handle of this window (a
        // terminal's console, a redirected output file or pipe the window was started with) and kept it for the
        // session. The agent checks its own token at start (not elevated, a configured reader) and exits otherwise.
        let tail = AGENT_START_ARGS
            .iter()
            .map(|a| perfy_win::helper::quote(a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
            .join(" ");
        let agent = perfy_win::helper::start_program(AGENT_EXE, &tail, Some(INSTALL_DIR))
            .map_err(|e| e.to_string())?;
        let pid = agent.pid;
        self.started = Some(agent);
        Ok(pid)
    }

    /// A zero wait on the kept process handle; the handle is closed once the exit code is read.
    fn agent_exit(&mut self, pid: u32) -> Option<u32> {
        let agent = self.started.as_ref().filter(|a| a.pid == pid)?;
        match agent.wait(0) {
            Ok(Some(code)) => {
                self.started = None;
                Some(code)
            }
            Ok(None) | Err(_) => None,
        }
    }

    fn agent_session(&self) -> AgentSession {
        agent_session_now()
    }

    /// Three registry reads (`KEY_QUERY_VALUE` only): the HKLM Run value and the two Startup apps records.
    fn agent_starts_at_sign_in(&self) -> bool {
        starts_at_sign_in(
            perfy_win::reg::hklm_strings(RUN_KEY, RUN_VALUE)
                .map(|v| v.is_some())
                .map_err(|e| e.to_string()),
            &[
                perfy_win::reg::hklm_binary(STARTUP_APPROVED_KEY, RUN_VALUE)
                    .map_err(|e| e.to_string()),
                perfy_win::reg::hkcu_binary(STARTUP_APPROVED_KEY, RUN_VALUE)
                    .map_err(|e| e.to_string()),
            ],
        )
    }

    fn save_report(
        &mut self,
        base: &str,
        text: &str,
    ) -> Result<crate::ui::report_save::SavedReport, String> {
        let dir = crate::ui::report_save::documents_dir()?;
        let (path, name) = crate::ui::report_save::save_new(&dir, base, |p| {
            perfy_win::outfile::write_new(p, text.as_bytes())
        })?;
        Ok(crate::ui::report_save::SavedReport {
            path,
            shown: format!("Documents\\{name}"),
        })
    }

    fn show_in_folder(&mut self, path: &str) -> Result<(), String> {
        // A Windows path holds no quote; Explorer takes `/select,"<path>"` as one argument. Nothing is inherited,
        // as for the agent (BC-2610). Explorer is the one in the Windows folder that the system names, never in a
        // folder that the `SystemRoot` variable names (BC-74, N4-PRIV-03).
        if path.contains('"') {
            return Err("the path holds a quote".to_owned());
        }
        let windows = perfy_win::oscheck::system_root().map_err(|e| e.to_string())?;
        perfy_win::helper::start_program(
            &format!("{}\\explorer.exe", windows.trim_end_matches('\\')),
            &format!("/select,\"{path}\""),
            None,
        )
        .map(drop)
        .map_err(|e| e.to_string())
    }

    fn change_components(&mut self) -> Result<(), String> {
        if self.setup.is_some() {
            return Err("Perfy's setup is being opened already.".to_owned());
        }
        let code = perfy_win::installed::perfy_product_code()
            .map_err(|e| e.to_string())?
            .ok_or(SETUP_NOT_INSTALLED)?;
        // From the System32 folder of the Windows folder the system names (BC-74), the ProductCode as Windows
        // Installer registered it (a braced GUID, checked by `perfy_win::installed`).
        let windows = perfy_win::oscheck::system_root().map_err(|e| e.to_string())?;
        let msiexec = format!("{}\\System32\\msiexec.exe", windows.trim_end_matches('\\'));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("perfy-setup-elevated".to_owned())
            .spawn(move || {
                let outcome =
                    match perfy_win::helper::start_elevated(&msiexec, &format!("/i {code}")) {
                        Ok(perfy_win::helper::Elevated::Started) => Ok(()),
                        Ok(perfy_win::helper::Elevated::Declined) => Err(SETUP_DECLINED.to_owned()),
                        Err(e) => Err(e.to_string()),
                    };
                let _ = tx.send(outcome);
            })
            .map_err(|e| e.to_string())?;
        self.setup = Some(rx);
        Ok(())
    }

    fn change_components_outcome(&mut self) -> Option<Result<(), String>> {
        let outcome = match self.setup.as_ref()?.try_recv() {
            Ok(o) => o,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("the setup start ended without an answer.".to_owned())
            }
        };
        self.setup = None;
        Some(outcome)
    }

    fn open_url(&mut self, url: &str) -> Result<(), String> {
        // `ShellExecuteExW` blocks until Windows has taken the address: a worker thread, and the window waits for it
        // a short time only, so that a stuck shell never freezes the window (AGENTS.md section 15).
        let url = url.to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("perfy-open-url".to_owned())
            .spawn(move || {
                let _ = tx.send(perfy_win::helper::open_url(&url).map_err(|e| e.to_string()));
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(OPEN_URL_WAIT).unwrap_or_else(|_| {
            Err("Windows did not answer in time; the browser may still open.".to_owned())
        })
    }

    fn image_names(&self, pids: &[u64]) -> Result<Vec<(u64, String)>, String> {
        crate::ui::gpu_users::names_of(pids, perfy_win::nt::process_image_name)
    }

    fn open_task_manager(&mut self) -> Result<(), String> {
        // Task Manager's manifest asks for `asInvoker` (it runs as this window's user, no elevation prompt), so
        // `CreateProcessW` starts it; from the System32 folder of the Windows folder the system names, never one that
        // the `SystemRoot` variable names (BC-74, N4-PRIV-03), with nothing inherited (BC-2610).
        let windows = perfy_win::oscheck::system_root().map_err(|e| e.to_string())?;
        perfy_win::helper::start_program(
            &format!("{}\\System32\\Taskmgr.exe", windows.trim_end_matches('\\')),
            "",
            None,
        )
        .map(drop)
        .map_err(|e| e.to_string())
    }
}

/// The signer window of a runtime whose audited hashes are `audited` (`perfy_model::amd_runtime`).
fn amd_window(audited: &[[u8; 32]]) -> perfy_win::vendor::SignerWindow<'_> {
    use perfy_model::amd_runtime as trust;
    perfy_win::vendor::SignerWindow {
        signature: perfy_win::trust::SignatureKind::Catalog,
        signer: trust::SIGNER,
        branch: trust::BRANCH,
        min: perfy_win::pe::FileVersion(trust::MIN_BUILD),
        ends_unix_s: trust::WINDOW_ENDS,
        audited,
    }
}

/// The session of this process as the agent is concerned (item 565, 576): two cheap session queries. The window asks
/// at the moments [`AgentSession`] lists; `perfy report` and `perfy report --hardware` ask once per command and hand
/// the answer to their renderers. A failed query of this process's session keeps the console words.
pub fn agent_session_now() -> AgentSession {
    AgentSession::of(
        perfy_win::session::current_session().map_err(|e| e.to_string()),
        perfy_win::session::active_console_session(),
    )
}

/// The System32 AMD runtimes against their window: link rule, folder rights, version window and audited markers,
/// without loading them (`perfy_win::vendor::assess_window`, as `perfy-collector doctor`).
pub fn amd_runtimes() -> Vec<(String, RuntimeState)> {
    use perfy_model::amd_runtime as trust;
    use perfy_win::vendor::{self, Build, Links};
    let Ok(system32) = vendor::system32() else {
        return Vec::new();
    };
    [
        (trust::ADLX_DLL, trust::ADLX_MARKERS),
        (trust::ADL_DLL, trust::ADL_MARKERS),
    ]
    .into_iter()
    .map(|(name, markers)| {
        let path = format!("{system32}\\{name}");
        let state = if !std::path::Path::new(&path).exists() {
            RuntimeState::Missing
        } else {
            match vendor::assess_window(
                &path,
                &amd_window(markers),
                Links::DriverStore,
                vendor::unix_now(),
            ) {
                Ok(Build::Audited { version }) => RuntimeState::Audited(version.to_string()),
                Ok(Build::Unaudited { version, .. }) => {
                    RuntimeState::Unaudited(version.to_string())
                }
                Err(r) => RuntimeState::Refused(r.to_string()),
            }
        };
        (name.to_owned(), state)
    })
    .collect()
}

/// The version of the runtime at `path`, without loading it: `Missing` when the file is absent; else the file is
/// opened under the driver-store link rule and checked as the agent's loader checks it (`HeldFile::open_with`,
/// `check_acl`: admin-only file and folders), read through the held handle, and its version resource parsed.
pub fn runtime_version_at(path: &str) -> NvmlState {
    use perfy_win::vendor::{HeldFile, Links};
    if !std::path::Path::new(path).exists() {
        return NvmlState::Missing;
    }
    let read = || -> Result<Vec<u8>, String> {
        let mut file = HeldFile::open_with(path, Links::DriverStore).map_err(|r| r.to_string())?;
        file.check_acl().map_err(|r| r.to_string())?;
        file.read_all().map_err(|r| r.to_string())
    };
    match read() {
        Ok(bytes) => version_of(&bytes),
        Err(why) => NvmlState::Refused(why),
    }
}

/// The state of a runtime's bytes: its file version, or refused without a version resource (pure).
pub fn version_of(bytes: &[u8]) -> NvmlState {
    match perfy_win::pe::file_version(bytes) {
        Some(v) => NvmlState::Read(v.to_string()),
        None => NvmlState::Refused("no version resource".to_owned()),
    }
}

/// `nvml.dll` in System32 ([`runtime_version_at`]).
pub fn nvml_runtime() -> NvmlState {
    match perfy_win::vendor::system32() {
        Ok(dir) => runtime_version_at(&format!("{dir}\\{}", perfy_model::nvml_runtime::NVML_DLL)),
        Err(r) => NvmlState::Refused(r.to_string()),
    }
}

/// Fixed facts, a recorded agent start and recorded report saves, for tests and screenshots: nothing is started or
/// written.
#[derive(Debug, Clone)]
pub struct FixedLocal {
    pub facts: LocalFacts,
    /// What a start returns.
    pub start: Result<u32, String>,
    starts: Arc<AtomicUsize>,
    /// The exit code [`Local::agent_exit`] reports for the started agent (`None`: it runs), shared with the clones
    /// of this value (a test sets it).
    exit: Arc<Mutex<Option<u32>>>,
    /// What a report save returns: `Ok` saves to `D:\Reports\<base>.md` (recorded in [`FixedLocal::saves`]).
    pub save: Result<(), String>,
    saves: Arc<Mutex<Vec<(String, String)>>>,
    /// The paths Explorer was asked to show.
    shown: Arc<Mutex<Vec<String>>>,
    /// The addresses the browser was asked to open.
    opened: Arc<Mutex<Vec<String>>>,
    /// What opening an address returns.
    pub open: Result<(), String>,
    /// The programs a process snapshot lists (process ID, image name), shared with the clones of this value, and
    /// what a read of them returns when it fails (item 434); the requests are recorded.
    names: Arc<Mutex<Vec<(u64, String)>>>,
    pub names_error: Option<String>,
    name_requests: Arc<Mutex<Vec<Vec<u64>>>>,
    /// What opening Task Manager returns.
    pub task_manager: Result<(), String>,
    /// What Change components returns at once, and its later answer (211c).
    pub change: Result<(), String>,
    pub change_outcome: Option<Result<(), String>>,
    changes: Arc<AtomicUsize>,
    /// Whether the agent starts at sign-in (on, as after an installation).
    pub sign_in: bool,
    /// The session this window runs in, as the agent is concerned (item 565): the console session, shared with the
    /// clones of this value (a test switches it while the window runs).
    session: Arc<Mutex<AgentSession>>,
    task_managers: Arc<AtomicUsize>,
    /// When set, the facts come from a worker job that waits for this lock (a test holds it to see the page
    /// while the check runs).
    gate: Option<Arc<Mutex<()>>>,
    /// The Windows accent colour this PC reports, shared with the clones of this value (a test changes it).
    accent: Arc<Mutex<Option<eframe::egui::Color32>>>,
}

impl FixedLocal {
    pub fn new(facts: LocalFacts) -> FixedLocal {
        FixedLocal {
            facts,
            start: Ok(4321),
            starts: Arc::new(AtomicUsize::new(0)),
            exit: Arc::new(Mutex::new(None)),
            save: Ok(()),
            saves: Arc::new(Mutex::new(Vec::new())),
            shown: Arc::new(Mutex::new(Vec::new())),
            opened: Arc::new(Mutex::new(Vec::new())),
            open: Ok(()),
            names: Arc::new(Mutex::new(Vec::new())),
            names_error: None,
            name_requests: Arc::new(Mutex::new(Vec::new())),
            task_manager: Ok(()),
            change: Ok(()),
            change_outcome: Some(Ok(())),
            changes: Arc::new(AtomicUsize::new(0)),
            sign_in: true,
            session: Arc::new(Mutex::new(AgentSession::Console)),
            task_managers: Arc::new(AtomicUsize::new(0)),
            gate: None,
            accent: Arc::new(Mutex::new(None)),
        }
    }

    /// The Windows accent colour reported, shared with the clones of this value: setting it changes what the
    /// window reads next.
    pub fn accent(&self) -> Arc<Mutex<Option<eframe::egui::Color32>>> {
        Arc::clone(&self.accent)
    }

    /// The reports saved, as (base name, text), shared with the clones of this value.
    pub fn saves(&self) -> Arc<Mutex<Vec<(String, String)>>> {
        Arc::clone(&self.saves)
    }

    /// The paths Explorer was asked to show, shared with the clones of this value.
    pub fn shown(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.shown)
    }

    /// The programs a process snapshot lists, as (process ID, image name), shared with the clones of this value: a
    /// test sets them.
    pub fn known_names(&self) -> Arc<Mutex<Vec<(u64, String)>>> {
        Arc::clone(&self.names)
    }

    /// The process IDs each name read asked for, shared with the clones of this value.
    pub fn image_name_requests(&self) -> Arc<Mutex<Vec<Vec<u64>>>> {
        Arc::clone(&self.name_requests)
    }

    /// The addresses the browser was asked to open, shared with the clones of this value.
    pub fn opened(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.opened)
    }

    /// Facts read by a worker job that waits until `gate` is free.
    pub fn gated(facts: LocalFacts, gate: Arc<Mutex<()>>) -> FixedLocal {
        FixedLocal {
            gate: Some(gate),
            ..FixedLocal::new(facts)
        }
    }

    /// A counter of the starts asked for, shared with the clones of this value.
    pub fn starts(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.starts)
    }

    /// The session the window is told it runs in, shared with the clones of this value: setting it changes what
    /// the window reads at its next query (item 565).
    pub fn session(&self) -> Arc<Mutex<AgentSession>> {
        Arc::clone(&self.session)
    }

    /// This value, telling the window it runs in `session`.
    pub fn in_session(self, session: AgentSession) -> FixedLocal {
        *self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = session;
        self
    }

    /// The started agent's exit code, shared with the clones of this value: setting it ends the agent.
    pub fn agent_exit_code(&self) -> Arc<Mutex<Option<u32>>> {
        Arc::clone(&self.exit)
    }

    /// A counter of the Task Manager openings asked for, shared with the clones of this value.
    pub fn task_managers(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.task_managers)
    }

    /// A counter of the Change components clicks that reached the local actions (211c).
    pub fn changes(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.changes)
    }
}

impl Default for FixedLocal {
    /// No agent installed, no AMD runtime, no PawnIO.
    fn default() -> FixedLocal {
        FixedLocal::new(LocalFacts {
            agent: AgentOffer::NotInstalled,
            runtimes: Vec::new(),
            nvml: NvmlState::Missing,
            pawnio: PawnioCheck::opened(Exposure::Absent),
            hw: HardwareLocal::default(),
            set_aside: SetAside::default(),
        })
    }
}

impl Local for FixedLocal {
    fn windows_accent(&self) -> Option<eframe::egui::Color32> {
        *self
            .accent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn facts(&self) -> LocalFacts {
        self.facts.clone()
    }

    fn facts_job(&self) -> Option<FactsJob> {
        let gate = self.gate.clone()?;
        let facts = self.facts.clone();
        Some(Box::new(move || {
            drop(
                gate.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            facts
        }))
    }

    fn start_agent(&mut self) -> Result<u32, String> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.start.clone()
    }

    fn agent_exit(&mut self, pid: u32) -> Option<u32> {
        if self.start.as_ref().ok() != Some(&pid) {
            return None;
        }
        *self
            .exit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn agent_starts_at_sign_in(&self) -> bool {
        self.sign_in
    }

    fn agent_session(&self) -> AgentSession {
        *self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save_report(
        &mut self,
        base: &str,
        text: &str,
    ) -> Result<crate::ui::report_save::SavedReport, String> {
        self.save.clone()?;
        self.saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((base.to_owned(), text.to_owned()));
        Ok(crate::ui::report_save::SavedReport {
            path: format!("D:\\Reports\\{base}.md"),
            shown: format!("Documents\\{base}.md"),
        })
    }

    fn show_in_folder(&mut self, path: &str) -> Result<(), String> {
        self.shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.to_owned());
        Ok(())
    }

    fn open_url(&mut self, url: &str) -> Result<(), String> {
        self.opened
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(url.to_owned());
        self.open.clone()
    }

    fn image_names(&self, pids: &[u64]) -> Result<Vec<(u64, String)>, String> {
        self.name_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(pids.to_vec());
        self.names_error.clone().map_or_else(
            || {
                let known = self
                    .names
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(known
                    .iter()
                    .filter(|(pid, _)| pids.contains(pid))
                    .cloned()
                    .collect())
            },
            Err,
        )
    }

    fn open_task_manager(&mut self) -> Result<(), String> {
        self.task_managers.fetch_add(1, Ordering::SeqCst);
        self.task_manager.clone()
    }

    fn change_components(&mut self) -> Result<(), String> {
        self.changes.fetch_add(1, Ordering::SeqCst);
        self.change.clone()
    }

    fn change_components_outcome(&mut self) -> Option<Result<(), String>> {
        if self.changes.load(Ordering::SeqCst) == 0 {
            return None;
        }
        self.change_outcome.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_scan::{
        crates_root, creation_kinds, helper_spawns, inheritance, linked_crate_findings,
        linked_crates, production, read, rel, sources,
    };

    /// The agent the UI starts is the one the installer registers in the HKLM Run value, with its arguments.
    #[test]
    fn the_agent_command_is_the_run_value() {
        let wxs = include_str!("../../../../installer/perfy.wxs");
        let run = format!("Value=\"&quot;{AGENT_EXE}&quot; {}\"", AGENT_ARGS.join(" "));
        assert!(wxs.contains(&run), "{run}");
        assert!(AGENT_EXE.starts_with(INSTALL_DIR));
        // AGENT-AUTOSTART: the window reads the value the installer writes.
        let row =
            format!("Root=\"HKLM\" Key=\"{RUN_KEY}\" Name=\"{RUN_VALUE}\" Type=\"string\" {run}");
        assert!(wxs.contains(&row), "{row}");
    }

    /// Item 207: the window's start is the Run value's command with `--replace`, which the Run value never has;
    /// the exit codes the window explains are the agent's.
    #[test]
    fn the_window_starts_the_run_value_s_command_with_replace() {
        assert_eq!(AGENT_START_ARGS[..AGENT_ARGS.len()], AGENT_ARGS);
        assert_eq!(AGENT_START_ARGS.last(), Some(&"--replace"));
        let wxs = include_str!("../../../../installer/perfy.wxs");
        assert!(!wxs.contains("--replace"));
        // Item 360: the admin module's agent checks count a supervisor the window started as the reader's agent.
        let admin = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let line = format!(
            "$script:PerfyAgentStartArguments = '{}'",
            AGENT_START_ARGS.join(" ")
        );
        assert!(admin.contains(&line), "{line}");
        let agent = include_str!("../../../perfy-agent/src/main.rs");
        assert!(agent.contains(&format!("pub const REFUSED: u8 = {AGENT_EXIT_REFUSED};")));
        assert!(agent.contains(&format!(
            "pub const ALREADY_RUNNING: u8 = {AGENT_EXIT_ALREADY_RUNNING};"
        )));
    }

    /// AGENT-AUTOSTART (DEC-180): the agent starts at sign-in while the Run value is there and no Startup apps
    /// record turns it off; a missing record leaves it on, a failed read counts as off.
    #[test]
    fn the_agent_starts_at_sign_in_unless_turned_off() {
        let on = vec![0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let off = vec![
            0x03, 0, 0, 0, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x01,
        ];
        let failed = || Err("access denied".to_owned());
        for (run, approvals, expected, why) in [
            (Ok(true), vec![Ok(None), Ok(None)], true, "no record: on"),
            (Ok(true), vec![Ok(Some(on.clone())), Ok(None)], true, "on"),
            (
                Ok(true),
                vec![Ok(Some(vec![0x06; 12])), Ok(None)],
                true,
                "on (06)",
            ),
            (
                Ok(true),
                vec![Ok(None), Ok(Some(off.clone()))],
                false,
                "off for the user",
            ),
            (
                Ok(true),
                vec![Ok(Some(off)), Ok(Some(on))],
                false,
                "off for the machine",
            ),
            (
                Ok(true),
                vec![Ok(Some(Vec::new())), Ok(None)],
                false,
                "an empty record",
            ),
            (
                Ok(true),
                vec![failed(), Ok(None)],
                false,
                "a record not read",
            ),
            (Ok(false), vec![Ok(None), Ok(None)], false, "no Run value"),
            (
                Err("access denied".to_owned()),
                vec![Ok(None), Ok(None)],
                false,
                "the Run value not read",
            ),
        ] {
            assert_eq!(starts_at_sign_in(run, &approvals), expected, "{why}");
        }
    }

    /// UIR-17 (BC-157): a start that is not offered said "not offered: Elevated" (the variant's Debug name). Each
    /// refusal is one sentence that names the cause and no Rust identifier.
    #[test]
    fn each_refusal_is_a_sentence_without_the_variant_name() {
        assert_eq!(AgentOffer::Available.refusal(), None);
        for (offer, name, cause) in [
            (AgentOffer::NotInstalled, "NotInstalled", "is missing from"),
            (AgentOffer::Elevated, "Elevated", "runs as administrator"),
            (
                AgentOffer::BuiltinAdministrator,
                "BuiltinAdministrator",
                "built-in Administrator",
            ),
            (
                AgentOffer::Unknown("access denied".to_owned()),
                "Unknown",
                "rights: access denied",
            ),
        ] {
            let text = offer.refusal().expect("a refusal");
            assert!(text.contains(cause), "{text}");
            assert!(!text.contains(name), "{text}");
        }
    }

    /// A token as `perfy_win::process::token_dump` reads it: `user` its SID, `elevation_type` 1 (no split token),
    /// 2 (the elevated half of a split token) or 3 (the standard half).
    fn token(user: &str, elevated: bool, elevation_type: i32) -> perfy_win::process::TokenDump {
        perfy_win::process::TokenDump {
            user: user.to_owned(),
            groups: Vec::new(),
            privileges: Vec::new(),
            elevated,
            elevation_type,
            integrity: None,
            session_id: 1,
        }
    }

    /// T4-UI: on the built-in Administrator account (RID 500) without a split token every program runs as
    /// administrator, so there is no standard window to point to; the refusal said "open Perfy from a standard
    /// window". That account's elevated window of a split token (Admin Approval Mode on), and any other elevated
    /// account, keep that sentence; a window that is not elevated is offered the agent.
    #[test]
    fn the_built_in_administrator_is_told_to_sign_in_with_a_standard_account() {
        const RID_500: &str = "S-1-5-21-1004336348-1177238915-682003330-500";
        let refusal = |user: &str, elevated: bool, kind: i32| {
            agent_offer_for(Ok(&token(user, elevated, kind)), || true).refusal()
        };
        assert_eq!(
            refusal(RID_500, true, 1).as_deref(),
            Some(
                "this account (the built-in Administrator) runs every program as administrator, and the agent \
                 never runs elevated: sign in with a standard account to start it"
            )
        );
        for (user, kind) in [
            (RID_500, 2),
            ("S-1-5-21-1004336348-1177238915-682003330-1001", 2),
            ("S-1-5-21-1004336348-1177238915-682003330-1500", 1),
            ("S-1-5-32-500", 1),
        ] {
            let text = refusal(user, true, kind).expect("a refusal");
            assert!(
                text.contains("open Perfy from a standard window"),
                "{user} {kind}: {text}"
            );
        }
        assert_eq!(refusal(RID_500, false, 3), None);
        assert_eq!(
            agent_offer_for(Err("Access is denied. (os error 5)".to_owned()), || true),
            AgentOffer::Unknown("Access is denied. (os error 5)".to_owned())
        );
    }

    /// UIR-41: the window's checks hash System32 files, so they run as a job on a worker thread; the fixed facts of
    /// tests are quick and run in place unless a test gates them.
    #[test]
    fn the_window_checks_on_a_worker_and_fixed_facts_in_place() {
        assert!(SystemLocal::default().facts_job().is_some());
        let fixed = FixedLocal::default();
        assert!(fixed.facts_job().is_none());
        let gated = FixedLocal::gated(fixed.facts.clone(), Arc::new(Mutex::new(())));
        let job = gated.facts_job().expect("a job");
        assert_eq!(job(), fixed.facts);
    }

    /// HR-5: a System32 runtime's version is read without loading it; a copy in a user-writable folder is refused
    /// by the folder rights; a missing file is Missing; bytes without a version resource are refused.
    #[test]
    fn os_a_runtime_version_is_read_only_from_an_admin_only_folder() {
        let system32 = perfy_win::vendor::system32().expect("System32");
        let path = format!("{system32}\\vcruntime140.dll");
        assert!(
            matches!(runtime_version_at(&path), NvmlState::Read(ref v) if v.starts_with("14.")),
            "{:?}",
            runtime_version_at(&path)
        );
        let dir = std::env::temp_dir().join(format!(
            "perfy-test-{}-{}",
            std::process::id(),
            perfy_ipc::name::test_name()
        ));
        std::fs::create_dir_all(&dir).expect("temp folder");
        let copy = dir.join("vcruntime140.dll");
        std::fs::copy(&path, &copy).expect("copy");
        let state = runtime_version_at(&copy.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(state, NvmlState::Refused(_)), "{state:?}");
        assert_eq!(
            runtime_version_at(&format!("{system32}\\perfy-no-such-runtime.dll")),
            NvmlState::Missing
        );
        assert_eq!(
            version_of(b"MZ not a PE image"),
            NvmlState::Refused("no version resource".to_owned())
        );
        assert_eq!(perfy_gpu_nvidia_name(), "nvml.dll");
    }

    /// The window reads the name the agent's loader uses (recorded once in perfy_model, BC-72).
    fn perfy_gpu_nvidia_name() -> &'static str {
        perfy_model::nvml_runtime::NVML_DLL
    }

    /// The tests run non-elevated (AGENTS.md §3): the installed agent is offered only when its file exists.
    #[test]
    fn os_the_offer_follows_the_installed_file_when_not_elevated() {
        let offer = SystemLocal::agent_offer();
        let installed = std::path::Path::new(AGENT_EXE).is_file();
        assert_eq!(
            offer,
            if installed {
                AgentOffer::Available
            } else {
                AgentOffer::NotInstalled
            }
        );
    }

    /// A child process for the name lookups: System32's `cmd.exe`, waiting on its input until the test ends.
    struct WaitingChild(std::process::Child);

    impl WaitingChild {
        fn start() -> WaitingChild {
            let system32 = perfy_win::vendor::system32().expect("System32");
            let child = std::process::Command::new(format!("{system32}\\cmd.exe"))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("cmd.exe starts");
            WaitingChild(child)
        }

        fn pid(&self) -> u64 {
            u64::from(self.0.id())
        }
    }

    impl Drop for WaitingChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The file name of this test binary, in lower case.
    fn own_file_name() -> String {
        std::env::current_exe()
            .expect("the test binary")
            .file_name()
            .expect("a file name")
            .to_string_lossy()
            .to_lowercase()
    }

    /// The names of an [`Local::image_names`] answer in lower case.
    fn lowered(names: Vec<(u64, String)>) -> Vec<(u64, String)> {
        names
            .into_iter()
            .map(|(pid, name)| (pid, name.to_lowercase()))
            .collect()
    }

    /// Whether this Windows build is one whose class 88 layout was checked; on another build every read fails.
    fn layout_checked() -> bool {
        perfy_win::nt::os_version().is_ok_and(|v| perfy_win::nt::layout_allowed(v.build))
    }

    /// Item 508: the window names its own process and a child it starts by their file names, looked up by ID.
    #[test]
    fn os_the_window_names_its_own_process_and_a_child_it_starts() {
        let child = WaitingChild::start();
        let me = u64::from(std::process::id());
        let named = SystemLocal::default().image_names(&[me, child.pid()]);
        if !layout_checked() {
            assert!(named.is_err(), "{named:?}");
            return;
        }
        assert_eq!(
            named.map(lowered),
            Ok(vec![
                (me, own_file_name()),
                (child.pid(), "cmd.exe".to_owned())
            ])
        );
    }

    /// Item 508: an ID that names no process is left out, and the read does not fail.
    #[test]
    fn os_an_id_that_names_no_process_is_left_out() {
        let named = SystemLocal::default().image_names(&[0xFFFF_FFFC]);
        if !layout_checked() {
            assert!(named.is_err(), "{named:?}");
            return;
        }
        assert_eq!(named, Ok(Vec::new()));
    }

    /// BC-3340: an ID beside the test's own (its ID plus 1 to 3) does not name it. Windows ignores the two low bits of
    /// a process ID: class 88 answers these IDs with the test's own image path, which the first assertion shows.
    #[test]
    fn os_an_id_beside_a_running_process_does_not_name_it() {
        if !layout_checked() {
            return;
        }
        let me = u64::from(std::process::id());
        let beside = [me + 1, me + 2, me + 3];
        let answered: Vec<String> = beside
            .iter()
            .map(|&pid| {
                perfy_win::nt::process_image_name(pid)
                    .map(|path| crate::ui::gpu_users::file_name(&path).to_lowercase())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(answered, vec![own_file_name(); 3], "class 88's answer");
        assert_eq!(SystemLocal::default().image_names(&beside), Ok(Vec::new()));
    }

    /// Item 508: at most 8 IDs are looked up. The test's own process asked for after 8 IDs that name no process is not
    /// named (the window shows "process <id>" for it, `gpu_users::GpuUsers::label`); asked for first, it is.
    #[test]
    fn os_only_the_first_eight_ids_are_looked_up() {
        if !layout_checked() {
            return;
        }
        let me = u64::from(std::process::id());
        let none: Vec<u64> = (0..8u64).map(|n| 0xFFFF_FFFC - 4 * n).collect();
        let last: Vec<u64> = none.iter().copied().chain([me]).collect();
        let first: Vec<u64> = [me].into_iter().chain(none.iter().copied()).collect();
        let local = SystemLocal::default();
        assert_eq!(
            (
                local.image_names(&last),
                local.image_names(&first).map(lowered)
            ),
            (Ok(Vec::new()), Ok(vec![(me, own_file_name())]))
        );
    }

    /// Item 508: the cost of the window's read of the GPU users' names by a lookup of each ID (class 88, this build)
    /// against the snapshot of every process and thread it read before (class 5: a new 1 MiB reader, one snapshot and
    /// a scan for the IDs, as `perfy_win::nt::image_names` did), for 2 IDs (a GPU's two largest users) and 8 (the most
    /// asked for); 200 reads of each, interleaved; prints the medians and the 90th percentiles. Slow tier; run with
    /// `--cargo-profile release`.
    #[test]
    fn slow_bench_gpu_user_names() {
        let snapshot_read = |wanted: &[u64]| -> usize {
            let mut reader = perfy_win::nt::ProcessReader::new().expect("a reader");
            let snapshot = reader.snapshot().expect("a snapshot");
            snapshot
                .iter()
                .map_while(Result::ok)
                .filter(|p| wanted.contains(&p.info.pid) && !p.image_name().is_empty())
                .count()
        };
        let local = SystemLocal::default();
        let child = WaitingChild::start();
        let me = u64::from(std::process::id());
        // Six more processes that class 88 names (the first ones listed: long-lived system processes).
        let others: Vec<u64> = perfy_win::nt::processes()
            .expect("a process list")
            .iter()
            .map(|p| p.info.pid)
            .filter(|&pid| {
                pid > crate::ui::gpu_users::SYSTEM_PID && pid != me && pid != child.pid()
            })
            .filter(|&pid| local.image_names(&[pid]).is_ok_and(|n| n.len() == 1))
            .take(6)
            .collect();
        let pids: Vec<u64> = [me, child.pid()].into_iter().chain(others).collect();
        assert_eq!(pids.len(), 8);
        let two = &pids[..2];
        let mut times: [Vec<f64>; 4] = Default::default();
        for _ in 0..200 {
            for (k, (wanted, snapshot)) in [
                (two, true),
                (two, false),
                (&pids[..], true),
                (&pids[..], false),
            ]
            .into_iter()
            .enumerate()
            {
                let t = std::time::Instant::now();
                let named = if snapshot {
                    snapshot_read(wanted)
                } else {
                    local.image_names(wanted).map_or(0, |n| n.len())
                };
                times[k].push(t.elapsed().as_secs_f64() * 1e3);
                std::hint::black_box(named);
            }
        }
        for t in &mut times {
            t.sort_by(f64::total_cmp);
        }
        let shown = |t: &Vec<f64>| format!("median {:.4} ms (p90 {:.4})", t[100], t[180]);
        eprintln!(
            "GPU user names, 2 IDs: snapshot {}, lookups {}; 8 IDs: snapshot {}, lookups {}",
            shown(&times[0]),
            shown(&times[1]),
            shown(&times[2]),
            shown(&times[3])
        );
        assert!(
            times[3][100] < times[0][100],
            "8 lookups cost less than one snapshot"
        );
    }

    /// The window's rule on one source file (BC-2610), from the collector's scanner (`perfy-collector`
    /// `tests/support/process_scan.rs`: production text, imports read, N4-PRIV-02): each process creation by its
    /// rule and each name that makes a handle inheritable, then the `perfy_win::helper` spawn functions it names.
    fn findings(src: &str) -> (Vec<String>, Vec<String>) {
        let text = production(src);
        let found = creation_kinds(&text, &[])
            .into_iter()
            .chain(inheritance(&text))
            .map(str::to_owned)
            .collect();
        (found, helper_spawns(&text))
    }

    /// BC-2610: the window and the CLI create processes only through `perfy_win::helper::start_program`, which
    /// inherits nothing (the agent, Explorer and Task Manager, this file), and through `std::process::Command` only in `perfy run`,
    /// whose command gets the console by design, so the window and the CLI make no handle inheritable. The two starts
    /// of this file used `std::process::Command`, which passed every inheritable handle of the window to the agent
    /// for the session, until 2026-10-31. Scans every module under `src/` and the first-party crates the window
    /// links but `perfy-win`; a name in a string fails loudly. `perfy run`'s second name is std's `CommandExt`, which
    /// sets the creation flag of its error mode (item 414).
    #[test]
    fn the_window_starts_programs_without_inheritance() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&root, &mut files);
        assert!(files.len() > 20, "{} source files", files.len());
        let mut found = Vec::new();
        let mut starts = Vec::new();
        for path in &files {
            let name = rel(&root, path);
            let (creations, spawns) = findings(&read(path));
            found.extend(creations.into_iter().map(|c| format!("{name}: {c}")));
            starts.extend(spawns.into_iter().map(|s| format!("{name}: {s}")));
        }
        assert_eq!(
            found,
            [
                "cli/run.rs: process::Command",
                "cli/run.rs: process::Command",
                "cli/run.rs: Command::new("
            ],
            "process creation outside perfy run, or an inheritable handle"
        );
        assert_eq!(
            starts,
            [
                "ui/local.rs: start_program",
                "ui/local.rs: start_program",
                "ui/local.rs: start_elevated",
                "ui/local.rs: open_url",
                "ui/local.rs: start_program"
            ],
            "the three starts, the elevated setup (211c) and the issue form's browser (439)"
        );
        let linked = linked_crates(&crates_root(), "perfy");
        assert!(
            linked.contains("perfy-ipc") && linked.contains("perfy-analyze"),
            "{linked:?}"
        );
        assert_eq!(
            linked_crate_findings("perfy"),
            Vec::<String>::new(),
            "process creation or an inheritable handle in a crate the window links"
        );
    }

    /// N4-PRIV-02: the window's rule finds the forms the per-line scan missed: std's `Command` renamed in a list,
    /// a helper spawn imported in a list, the helper module renamed alone or in a list, and a glob import; std's
    /// `Command` and a helper spawn by their path were found before too.
    #[test]
    fn each_form_of_a_creation_is_found() {
        let found = |src: &str| {
            let (creations, spawns) = findings(src);
            creations.len() + spawns.len()
        };
        for (form, src) in [
            (
                "std Command renamed in a list",
                "use std::process::{Command as Cmd, Stdio};\nfn f() {\n    let _ = Cmd::new(\"x.exe\").spawn();\n}\n",
            ),
            (
                "a helper spawn imported in a list",
                "use perfy_win::helper::{Job, spawn_piped};\nfn f() {\n    let _ = spawn_piped(&exe, &args, &cwd, &env, &job, policy, sddl);\n}\n",
            ),
            (
                "the helper module renamed",
                "use perfy_win::helper as h;\nfn f() {\n    let _ = h::spawn_with_output(&exe, &args, &cwd, &env, &job, policy, sddl);\n}\n",
            ),
            (
                "the helper module renamed in a list",
                "use perfy_win::{helper as h, token};\nfn f() {\n    let _ = h::spawn_in(&exe, &args, &cwd, &env, None, policy);\n}\n",
            ),
            (
                "the helper module glob-imported",
                "use perfy_win::helper::*;\nfn f() {\n    let _ = spawn(&exe, &args, &cwd, &env, &job, policy);\n}\n",
            ),
            (
                "std Command by its path",
                "fn f() {\n    let _ = std::process::Command::new(\"x.exe\").spawn();\n}\n",
            ),
            (
                "a helper spawn by its path",
                "fn f() {\n    let _ = perfy_win::helper::spawn_piped(&exe, &args, &cwd, &env, &job, policy, sddl);\n}\n",
            ),
        ] {
            assert!(found(src) > 0, "{form}");
        }
        assert_eq!(
            findings("fn f() {\n    let _ = perfy_win::helper::quote(a);\n}\n"),
            (Vec::new(), Vec::new())
        );
    }

    /// BC-74 (N4-PRIV-03): the window and the CLI take the Windows folder from the system
    /// (`perfy_win::oscheck::system_root`), never from the `SystemRoot` or `windir` variable. Until 2026-11-01 the
    /// window started `<SystemRoot>\explorer.exe` for "Open the folder", and the Documents check compared the
    /// folder with the variable. A string that names either variable (any case, `%windir%` too) in production code
    /// fails; comment lines and test items are left out (BC-2402).
    #[test]
    fn the_window_takes_the_windows_folder_from_the_system() {
        const NAMES: [&str; 4] = ["\"systemroot\"", "\"windir\"", "%systemroot%", "%windir%"];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&root, &mut files);
        assert!(files.len() > 20, "{} source files", files.len());
        let mut found = Vec::new();
        for path in &files {
            let rel = path
                .strip_prefix(&root)
                .expect("under src")
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(path).expect("source file");
            let production = crate::source_scan_tests::without_test_items(&text);
            for (n, line) in production.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                if !lower.trim_start().starts_with("//") && NAMES.iter().any(|v| lower.contains(v))
                {
                    found.push(format!("{rel}:{}", n + 1));
                }
            }
        }
        assert_eq!(
            found,
            Vec::<String>::new(),
            "the Windows folder from the environment"
        );
    }

    /// BC-2401: an account that the device's DACL always admits (SYSTEM, an enabled Administrators group: an elevated
    /// window) does not open the device, where its open read "open to this non-administrator account"; any other
    /// account opens it once; a token that cannot be read opens it too, and the line keeps the error.
    #[test]
    fn a_privileged_window_does_not_open_the_device() {
        let calls = std::cell::Cell::new(0);
        let open = || {
            calls.set(calls.get() + 1);
            Exposure::Exposed
        };
        assert_eq!(pawnio_check(Ok(true), open), PawnioCheck::Privileged);
        assert_eq!(calls.get(), 0, "a privileged account does not open it");
        assert_eq!(
            pawnio_check(Ok(false), open),
            PawnioCheck::opened(Exposure::Exposed)
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            pawnio_check(
                Err("OpenProcessToken failed: Win32 error 5".to_owned()),
                open
            ),
            PawnioCheck::Opened {
                exposure: Exposure::Exposed,
                unclassified: Some("OpenProcessToken failed: Win32 error 5".to_owned()),
            }
        );
        assert_eq!(calls.get(), 2, "an unclassified account opens it");
    }

    /// This machine's AMD runtimes pass their window, and PawnIO's device is closed to this account (the tests run
    /// non-elevated, AGENTS.md §3, so the account is classified and not privileged).
    #[test]
    fn hw_the_local_facts_of_this_machine() {
        let facts = SystemLocal::default().facts();
        // No NVIDIA display driver here (HR-5).
        assert_eq!(facts.nvml, NvmlState::Missing);
        assert_eq!(facts.runtimes.len(), 2);
        for (name, state) in &facts.runtimes {
            assert!(
                matches!(state, RuntimeState::Audited(_) | RuntimeState::Unaudited(_)),
                "{name}: {state:?}"
            );
        }
        assert!(
            matches!(
                facts.pawnio,
                PawnioCheck::Opened {
                    exposure: Exposure::NotExposed | Exposure::Absent,
                    unclassified: None
                }
            ),
            "{:?}",
            facts.pawnio
        );
    }
}
