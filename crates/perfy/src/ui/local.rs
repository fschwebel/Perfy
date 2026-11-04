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

use perfy_win::exposure::Exposure;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The installed agent: the path of the installer's fixed HKLM Run value (`installer/perfy.wxs`).
pub const AGENT_EXE: &str = r"C:\Program Files\Perfy\perfy-agent.exe";
/// The install folder, the agent's working folder.
pub const INSTALL_DIR: &str = r"C:\Program Files\Perfy";
/// The arguments of the Run value: the supervisor, which starts and restarts the worker.
pub const AGENT_ARGS: [&str; 1] = ["--supervise"];

/// Whether the UI may offer to start the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentOffer {
    /// The installed agent exists and this window is not elevated.
    Available,
    /// No `perfy-agent.exe` in the install folder.
    NotInstalled,
    /// This window runs elevated: the agent never runs elevated (it refuses), so it is not offered.
    Elevated,
    /// The token could not be read.
    Unknown(String),
}

impl AgentOffer {
    /// Why the agent cannot be started from this window, as one sentence for the screen; `None` when it can. The
    /// Debug name of the variant never reaches the window (BC-157).
    pub fn refusal(&self) -> Option<String> {
        match self {
            AgentOffer::Available => None,
            AgentOffer::NotInstalled => Some(format!(
                "perfy-agent.exe is not installed in {INSTALL_DIR} (the installer's Agent feature)"
            )),
            AgentOffer::Elevated => Some(
                "This window runs as administrator and the agent never runs elevated: open Perfy from a standard \
                 window to start it"
                    .to_owned(),
            ),
            AgentOffer::Unknown(e) => Some(format!("Cannot read this window's rights: {e}")),
        }
    }
}

/// An AMD display-driver runtime as the agent would accept it (`perfy_model::amd_runtime`), checked without
/// loading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    /// Not in System32 (no AMD display driver).
    Missing,
    /// The audited build.
    Audited(String),
    /// A newer build of the audited branch within the version window, not the audited one.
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

/// The local facts the Sensors & coverage page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFacts {
    pub agent: AgentOffer,
    pub runtimes: Vec<(String, RuntimeState)>,
    pub nvml: NvmlState,
    pub pawnio: PawnioCheck,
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
    /// Starts the installed agent as this user; returns its process ID.
    fn start_agent(&mut self) -> Result<u32, String>;
    /// Writes the report `text` as a new file named after `base` in the user's Documents folder (HW-REPORT-BUTTON,
    /// [`crate::ui::report_save::save_new`]: `base.md`, else `base-2.md`, ...; nothing is overwritten).
    fn save_report(
        &mut self,
        base: &str,
        text: &str,
    ) -> Result<crate::ui::report_save::SavedReport, String>;
    /// Opens Explorer on the folder of `path` with the file selected.
    fn show_in_folder(&mut self, path: &str) -> Result<(), String>;
}

/// The checks of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLocal;

impl SystemLocal {
    fn agent_offer() -> AgentOffer {
        match perfy_win::process::token_dump() {
            Err(e) => AgentOffer::Unknown(e.to_string()),
            Ok(t) if t.elevated => AgentOffer::Elevated,
            Ok(_) if std::path::Path::new(AGENT_EXE).is_file() => AgentOffer::Available,
            Ok(_) => AgentOffer::NotInstalled,
        }
    }
}

impl Local for SystemLocal {
    fn facts(&self) -> LocalFacts {
        LocalFacts {
            agent: SystemLocal::agent_offer(),
            runtimes: amd_runtimes(),
            nvml: nvml_runtime(),
            pawnio: pawnio_check(
                perfy_win::token::process_is_privileged().map_err(|e| e.to_string()),
                || perfy_win::exposure::check(perfy_win::exposure::PAWNIO_DEVICE),
            ),
        }
    }

    fn facts_job(&self) -> Option<FactsJob> {
        Some(Box::new(|| SystemLocal.facts()))
    }

    fn start_agent(&mut self) -> Result<u32, String> {
        if let Some(why) = SystemLocal::agent_offer().refusal() {
            return Err(why);
        }
        // The same command as the Run value, from the install folder, and nothing inherited (BC-2610): through
        // `std::process::Command` the agent got every inheritable handle of this window (a terminal's console, a
        // redirected output file or pipe the window was started with) and kept it for the session. The agent
        // checks its own token at start (not elevated, a configured reader) and exits otherwise.
        let tail = AGENT_ARGS
            .iter()
            .map(|a| perfy_win::helper::quote(a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
            .join(" ");
        perfy_win::helper::start_program(AGENT_EXE, &tail, Some(INSTALL_DIR))
            .map(|agent| agent.pid)
            .map_err(|e| e.to_string())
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
}

/// The signer window of a runtime whose audited hash is `audited` (`perfy_model::amd_runtime`).
fn amd_window(audited: &[[u8; 32]]) -> perfy_win::vendor::SignerWindow<'_> {
    use perfy_model::amd_runtime as trust;
    perfy_win::vendor::SignerWindow {
        signature: perfy_win::trust::SignatureKind::Catalog,
        signer: trust::SIGNER,
        branch: trust::BRANCH,
        min: perfy_win::pe::FileVersion(trust::AUDITED_BUILD),
        ends_unix_s: trust::WINDOW_ENDS,
        audited,
    }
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
        (trust::ADLX_DLL, trust::ADLX_SHA256),
        (trust::ADL_DLL, trust::ADL_SHA256),
    ]
    .into_iter()
    .map(|(name, marker)| {
        let path = format!("{system32}\\{name}");
        let markers = [marker];
        let state = if !std::path::Path::new(&path).exists() {
            RuntimeState::Missing
        } else {
            match vendor::assess_window(
                &path,
                &amd_window(&markers),
                Links::DriverStore,
                vendor::unix_now(),
            ) {
                Ok(Build::Audited) => RuntimeState::Audited(
                    perfy_win::pe::FileVersion(trust::AUDITED_BUILD).to_string(),
                ),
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
    /// What a report save returns: `Ok` saves to `D:\Reports\<base>.md` (recorded in [`FixedLocal::saves`]).
    pub save: Result<(), String>,
    saves: Arc<Mutex<Vec<(String, String)>>>,
    /// The paths Explorer was asked to show.
    shown: Arc<Mutex<Vec<String>>>,
    /// When set, the facts come from a worker job that waits for this lock (a test holds it to see the page
    /// while the check runs).
    gate: Option<Arc<Mutex<()>>>,
}

impl FixedLocal {
    pub fn new(facts: LocalFacts) -> FixedLocal {
        FixedLocal {
            facts,
            start: Ok(4321),
            starts: Arc::new(AtomicUsize::new(0)),
            save: Ok(()),
            saves: Arc::new(Mutex::new(Vec::new())),
            shown: Arc::new(Mutex::new(Vec::new())),
            gate: None,
        }
    }

    /// The reports saved, as (base name, text), shared with the clones of this value.
    pub fn saves(&self) -> Arc<Mutex<Vec<(String, String)>>> {
        Arc::clone(&self.saves)
    }

    /// The paths Explorer was asked to show, shared with the clones of this value.
    pub fn shown(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.shown)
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
}

impl Default for FixedLocal {
    /// No agent installed, no AMD runtime, no PawnIO.
    fn default() -> FixedLocal {
        FixedLocal::new(LocalFacts {
            agent: AgentOffer::NotInstalled,
            runtimes: Vec::new(),
            nvml: NvmlState::Missing,
            pawnio: PawnioCheck::opened(Exposure::Absent),
        })
    }
}

impl Local for FixedLocal {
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
    }

    /// UIR-17 (BC-157): a start that is not offered said "not offered: Elevated" (the variant's Debug name). Each
    /// refusal is one sentence that names the cause and no Rust identifier.
    #[test]
    fn each_refusal_is_a_sentence_without_the_variant_name() {
        assert_eq!(AgentOffer::Available.refusal(), None);
        for (offer, name, cause) in [
            (
                AgentOffer::NotInstalled,
                "NotInstalled",
                "is not installed in",
            ),
            (AgentOffer::Elevated, "Elevated", "runs as administrator"),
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

    /// UIR-41: the window's checks hash System32 files, so they run as a job on a worker thread; the fixed facts of
    /// tests are quick and run in place unless a test gates them.
    #[test]
    fn the_window_checks_on_a_worker_and_fixed_facts_in_place() {
        assert!(SystemLocal.facts_job().is_some());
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
    /// inherits nothing (the agent and Explorer, this file), and through `std::process::Command` only in `perfy run`,
    /// whose command gets the console by design, so the window and the CLI make no handle inheritable. The two starts
    /// of this file used `std::process::Command`, which passed every inheritable handle of the window to the agent
    /// for the session, until 2026-10-31. Scans every module under `src/` and the first-party crates the window
    /// links but `perfy-win`; a name in a string fails loudly.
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
            ["cli/run.rs: process::Command", "cli/run.rs: Command::new("],
            "process creation outside perfy run, or an inheritable handle"
        );
        assert_eq!(
            starts,
            ["ui/local.rs: start_program", "ui/local.rs: start_program"],
            "the two starts"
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
        let facts = SystemLocal.facts();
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
