//! What the UI checks and does on this machine itself, as the signed-in user and never elevated (docs/design/ui.md
//! §1 and §3.8): starting the installed agent when the collector reports `NoAgentInSession`, the trust state of the
//! AMD runtimes the agent loads (SG3a D1, DEC-101: the assessment `perfy-collector doctor` makes, without loading
//! them and without the signer step, which the agent performs before it loads one), and whether the PawnIO device
//! opens for this account (TM-59, DEC-105 item 2: an open that is refused, as `doctor` does); and the redacted report
//! the Hardware support card writes to the Documents folder and shows in Explorer (HW-REPORT-BUTTON).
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

/// The local facts the Sensors & coverage page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFacts {
    pub agent: AgentOffer,
    pub runtimes: Vec<(String, RuntimeState)>,
    pub pawnio: Exposure,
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
            pawnio: perfy_win::exposure::check(perfy_win::exposure::PAWNIO_DEVICE),
        }
    }

    fn facts_job(&self) -> Option<FactsJob> {
        Some(Box::new(|| SystemLocal.facts()))
    }

    fn start_agent(&mut self) -> Result<u32, String> {
        if let Some(why) = SystemLocal::agent_offer().refusal() {
            return Err(why);
        }
        // The same command as the Run value, from the install folder, with no inherited standard handles. The
        // agent checks its own token at start (not elevated, a configured reader) and exits otherwise.
        std::process::Command::new(AGENT_EXE)
            .args(AGENT_ARGS)
            .current_dir(INSTALL_DIR)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|child| child.id())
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
        use std::os::windows::process::CommandExt;
        // A Windows path holds no quote; Explorer takes `/select,"<path>"` as one argument.
        if path.contains('"') {
            return Err("the path holds a quote".to_owned());
        }
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        std::process::Command::new(format!("{}\\explorer.exe", windows.trim_end_matches('\\')))
            .raw_arg(format!("/select,\"{path}\""))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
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
            pawnio: Exposure::Absent,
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

    /// This machine's AMD runtimes pass their window, and PawnIO's device is closed to this account.
    #[test]
    fn hw_the_local_facts_of_this_machine() {
        let facts = SystemLocal.facts();
        assert_eq!(facts.runtimes.len(), 2);
        for (name, state) in &facts.runtimes {
            assert!(
                matches!(state, RuntimeState::Audited(_) | RuntimeState::Unaudited(_)),
                "{name}: {state:?}"
            );
        }
        assert!(
            matches!(facts.pawnio, Exposure::NotExposed | Exposure::Absent),
            "{:?}",
            facts.pawnio
        );
    }
}
