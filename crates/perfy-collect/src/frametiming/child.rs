//! Starting the PresentMon child (M8, sensors.md section 8, security-architecture.md sections 3 and 5, threat
//! model TM-62, gate item SG4-01).
//!
//! [`PinnedLauncher`] is the only production path: it verifies `<install folder>\<pin::FILE_NAME>` on a held
//! handle against the pin (path, one link, admin-only file and ancestors, SHA-256, no version resource,
//! Authenticode signer Intel Corporation) and, while the handles are held, creates the process with
//! `lpApplicationName` = that path, the install folder as working folder, the environment
//! `SystemRoot=<Windows>` and `PATH=<Windows>\System32;<Windows>`, the fixed [`arguments`], a new job
//! ([`job_limits`]) and the mitigation words of [`mitigation_policy`] applied at creation, the restricted
//! child-process policy, and a handle list holding only the write ends of its output and error pipes (descriptor:
//! the collector's account only). Nothing in its command line comes from outside but the target's process ID
//! and Perfy's own session name.

use super::pin;
use perfy_model::status::ReasonCode;
use perfy_win::helper::{self, Helper, Job, JobLimits, PipeReader, policy};
use perfy_win::vendor::{self, Pin, Refusal, RefusalClass, VersionRule};

/// The ETW session of the installed service.
pub const SERVICE_SESSION: &str = perfy_win::etw::SERVICE_SESSION;

/// The ETW session of a console host (`Perfy_PM_<pid>`, VR-08), so that it never stops the service's.
pub fn console_session(pid: u32) -> String {
    format!("{SERVICE_SESSION}_{pid}")
}

/// The only session names Perfy creates or stops (SG4-04). The rule lives in `perfy_win::etw`, whose
/// `stop_session` applies it itself (SG4-F06).
pub use perfy_win::etw::session_allowed;

/// The fixed command-line arguments (after the program name): the target by process ID, CSV rows on the
/// standard output with QPC times, Perfy's own session, reclaimed if a crash left it. Never `--process_name`,
/// `--restart_as_admin`, `--output_file`, `--etl_file` or `--hotkey`.
pub fn arguments(target_pid: u32, session: &str) -> Vec<String> {
    vec![
        "--process_id".to_owned(),
        target_pid.to_string(),
        "--output_stdout".to_owned(),
        "--session_name".to_owned(),
        session.to_owned(),
        "--stop_existing_session".to_owned(),
        "--qpc_time".to_owned(),
    ]
}

/// The mitigation words applied to the child at creation (security-architecture.md section 5), measured with
/// the pinned executable at M8 (`hw_presentmon_mitigation_measurement`): the helper set (heap terminate,
/// bottom-up and high-entropy ASLR, strict handle checks, extension points disabled, fonts disabled, image loads
/// only local, not low-label, System32 first; CET shadow stacks in compatibility mode), plus dynamic code
/// prohibited, plus Microsoft-signed DLLs only (the Intel-signed executable itself is the process image; it
/// loads only Windows DLLs: static C runtime, delay-loaded advapi32, shell32, tdh and user32).
pub fn mitigation_policy() -> [u64; 2] {
    let [first, second] = helper::mitigation_policy(helper::Optional {
        prohibit_dynamic_code: true,
        win32k_disable: false,
    });
    [first | policy::BLOCK_NON_MICROSOFT_BINARIES, second]
}

/// Policies never applied to the child (checked absent by a test): Win32k system calls disabled (PresentMon
/// delay-loads user32 and ends with 0xC06D007E, measured).
pub const NEVER: u64 = policy::WIN32K_SYSTEM_CALL_DISABLE;

/// Hard CPU-rate cap of the child's job, in percent of the machine: a safety net far above the 1.5 % of one
/// core budget (1 % of 32 logical processors is 32 % of one core), so that a runaway child cannot take a core.
pub const CPU_CAP_PERCENT: u32 = 1;
/// Committed memory cap of the child, bytes.
pub const MEMORY_CAP: usize = 256 << 20;

/// The child's job: kill on close, one process, the memory cap, die on unhandled exception, the CPU cap.
pub fn job_limits() -> JobLimits {
    JobLimits {
        process_memory: MEMORY_CAP,
        cpu_percent: CPU_CAP_PERCENT,
    }
}

/// A started child: its job (closing it kills the child), the process and its two output pipes (taken by the
/// supervisor's reader threads).
#[derive(Debug)]
pub struct Child {
    pub job: Job,
    pub process: Helper,
    pub stdout: Option<PipeReader>,
    pub stderr: Option<PipeReader>,
}

/// Why the child was not started.
#[derive(Debug)]
pub enum LaunchError {
    /// The executable failed the vendor checks.
    Refused(Refusal),
    /// The executable is not there (the FrameTiming feature is not installed).
    NotInstalled,
    /// Creating the job, the pipes or the process failed.
    Spawn(perfy_win::Error),
    /// A launcher given a session name outside [`session_allowed`].
    Session(String),
}

impl LaunchError {
    /// The status reason of the frame-timing source.
    pub fn reason(&self) -> ReasonCode {
        match self {
            LaunchError::Refused(r) => match r.class() {
                RefusalClass::UnsafeDirectoryAcl => ReasonCode::UnsafeDirectoryAcl,
                RefusalClass::HashNotAllowListed => ReasonCode::HashNotAllowListed,
                RefusalClass::VersionNotAllowListed => ReasonCode::VersionNotAllowListed,
                RefusalClass::SignatureInvalid => ReasonCode::SignatureInvalid,
                RefusalClass::RuntimeMissing => ReasonCode::VendorRuntimeMissing,
                RefusalClass::Os => ReasonCode::Transient,
            },
            LaunchError::NotInstalled => ReasonCode::NotPresent,
            LaunchError::Spawn(_) => ReasonCode::Transient,
            LaunchError::Session(_) => ReasonCode::NotSupported,
        }
    }

    /// Whether retrying later can help (a refused or missing file stays refused until the installation
    /// changes).
    pub fn retryable(&self) -> bool {
        matches!(self, LaunchError::Spawn(_))
            || matches!(self, LaunchError::Refused(r) if r.class() == RefusalClass::Os)
    }
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaunchError::Refused(r) => write!(f, "PresentMon refused: {r}"),
            LaunchError::NotInstalled => write!(f, "PresentMon is not installed"),
            LaunchError::Spawn(e) => write!(f, "PresentMon could not start: {e}"),
            LaunchError::Session(s) => write!(f, "session name {s:?} is not Perfy's"),
        }
    }
}

/// Starts a child for a target process ID.
pub trait Launcher: Send {
    /// The ETW session the child creates (stopped by name after the child ended).
    fn session(&self) -> &str;
    fn launch(&mut self, target_pid: u32) -> Result<Child, LaunchError>;
}

/// The pin as a vendor allow-list entry.
pub fn vendor_pin() -> Pin<'static> {
    Pin {
        sha256: pin::SHA256,
        version: VersionRule::Absent,
        signature: perfy_win::trust::SignatureKind::Embedded,
        signer: pin::SIGNER,
    }
}

/// The production launcher: the pinned executable in the install folder, verified before every start.
#[derive(Debug, Clone)]
pub struct PinnedLauncher {
    install_dir: String,
    exe: String,
    session: String,
    pipe_sddl: String,
}

impl PinnedLauncher {
    /// `install_dir` is the admin-only install folder (`C:\Program Files\Perfy` for the service); `session` must
    /// pass [`session_allowed`]; `pipe_sddl` is the descriptor of the output pipes.
    pub fn new(install_dir: &str, session: &str, pipe_sddl: &str) -> Result<Self, LaunchError> {
        if !session_allowed(session) {
            return Err(LaunchError::Session(session.to_owned()));
        }
        let install_dir = install_dir.trim_end_matches('\\').to_owned();
        Ok(PinnedLauncher {
            exe: format!("{install_dir}\\{}", pin::FILE_NAME),
            install_dir,
            session: session.to_owned(),
            pipe_sddl: pipe_sddl.to_owned(),
        })
    }

    pub fn exe(&self) -> &str {
        &self.exe
    }
}

/// The environment of the child: the Windows folder and a PATH of System32 and the Windows folder only.
pub fn environment() -> Result<Vec<(String, String)>, perfy_win::Error> {
    let root = perfy_win::oscheck::system_root()?;
    Ok(vec![
        ("SystemRoot".to_owned(), root.clone()),
        ("PATH".to_owned(), format!("{root}\\System32;{root}")),
    ])
}

/// Creates the child of a verified file in a new job, while the file's handles are held
/// ([`vendor::VerifiedFile::while_held`]); the handles are closed when this returns. Only a [`vendor::VerifiedFile`]
/// can be started (R2-F04): a path, or an opened file that skipped verification steps 3 to 5, does not compile.
///
/// ```compile_fail,E0308
/// // A path cannot be started (R2-F04).
/// use perfy_collect::frametiming::child;
/// let env = child::environment().unwrap();
/// let _ = child::spawn(r"C:\Windows\System32\cmd.exe", &[], r"C:\", &env, [0, 0], "");
/// ```
///
/// ```compile_fail,E0308
/// // Nor an opened, unverified file (R2-F04).
/// use perfy_collect::frametiming::child;
/// let held = perfy_win::vendor::HeldFile::open(r"C:\Windows\System32\cmd.exe").unwrap();
/// let env = child::environment().unwrap();
/// let _ = child::spawn(held, &[], r"C:\", &env, [0, 0], "");
/// ```
pub fn spawn(
    exe: vendor::VerifiedFile,
    args: &[String],
    cwd: &str,
    env: &[(String, String)],
    policy: [u64; 2],
    pipe_sddl: &str,
) -> Result<Child, perfy_win::Error> {
    exe.while_held(|path| spawn_path(path, args, cwd, env, policy, pipe_sddl))
}

/// TEST BUILDS ONLY: [`spawn`] for a file that is not verified (the fake PresentMon, a System32 tool, the
/// hw tier's PresentMon in the user-writable tools folder, whose handle the caller holds). Refused in a release
/// build, and called only from test code (`only_test_code_starts_an_unverified_file`, R2-F04).
#[doc(hidden)]
pub fn spawn_unverified_for_tests(
    exe: &str,
    args: &[String],
    cwd: &str,
    env: &[(String, String)],
    policy: [u64; 2],
    pipe_sddl: &str,
) -> Result<Child, perfy_win::Error> {
    if !cfg!(debug_assertions) {
        return Err(perfy_win::Error::Malformed {
            api: "spawn_unverified_for_tests",
            what: "a test-only start in a release build",
        });
    }
    spawn_path(exe, args, cwd, env, policy, pipe_sddl)
}

fn spawn_path(
    exe: &str,
    args: &[String],
    cwd: &str,
    env: &[(String, String)],
    policy: [u64; 2],
    pipe_sddl: &str,
) -> Result<Child, perfy_win::Error> {
    let job = Job::new(job_limits())?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (process, stdout, stderr) =
        helper::spawn_with_output(exe, &args, cwd, &env, &job, policy, pipe_sddl)?;
    Ok(Child {
        job,
        process,
        stdout: Some(stdout),
        stderr: Some(stderr),
    })
}

impl Launcher for PinnedLauncher {
    fn session(&self) -> &str {
        &self.session
    }

    fn launch(&mut self, target_pid: u32) -> Result<Child, LaunchError> {
        if !std::path::Path::new(&self.exe).exists() {
            return Err(LaunchError::NotInstalled);
        }
        let held = vendor::verify_pinned(&self.exe, &vendor_pin()).map_err(LaunchError::Refused)?;
        let env = environment().map_err(LaunchError::Spawn)?;
        let args = arguments(target_pid, &self.session);
        spawn(
            held,
            &args,
            &self.install_dir,
            &env,
            mitigation_policy(),
            &self.pipe_sddl,
        )
        .map_err(LaunchError::Spawn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R2-F04 (BC-794): the unverified start is called only from test code: a test file (`tests.rs`,
    /// `*_tests.rs`, a `tests` folder) or this module's own definition.
    #[test]
    fn only_test_code_starts_an_unverified_file() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read_dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates folder");
        let mut files = Vec::new();
        for krate in std::fs::read_dir(crates).expect("crates").flatten() {
            let src = krate.path().join("src");
            if src.is_dir() {
                walk(&src, &mut files);
            }
        }
        let is_test = |p: &std::path::Path| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name == "tests.rs"
                || name.ends_with("_tests.rs")
                || p.components().any(|c| c.as_os_str() == "tests")
        };
        let own = std::path::Path::new(file!());
        let callers: Vec<String> = files
            .iter()
            .filter(|p| !is_test(p) && !p.ends_with(own))
            .filter(|p| {
                std::fs::read_to_string(p).is_ok_and(|s| s.contains("spawn_unverified_for_tests"))
            })
            .map(|p| p.display().to_string())
            .collect();
        assert!(files.len() > 100, "the scan found the sources");
        assert_eq!(callers, Vec::<String>::new());
    }

    #[test]
    fn only_perfys_session_names_are_allowed() {
        for ok in [
            "Perfy_PM",
            "Perfy_PM_1234",
            "perfy-test-0123abcd-ef",
            "perfy-test-x",
        ] {
            assert!(session_allowed(ok), "{ok}");
        }
        for bad in [
            "",
            "RSXTraceSession",
            "PresentMon",
            "Perfy_PM_",
            "Perfy_PM_12a",
            "perfy_pm",
            "perfy-test-",
            "perfy-test-a b",
            "perfy-test-a;b",
            &format!("perfy-test-{}", "a".repeat(60)),
            "NT Kernel Logger",
        ] {
            assert!(!session_allowed(bad), "{bad}");
        }
        assert!(session_allowed(&console_session(4242)));
    }

    #[test]
    fn the_arguments_are_the_fixed_list() {
        assert_eq!(
            arguments(77, "Perfy_PM").join(" "),
            "--process_id 77 --output_stdout --session_name Perfy_PM --stop_existing_session --qpc_time"
        );
        for forbidden in [
            "--process_name",
            "--restart_as_admin",
            "--output_file",
            "--etl_file",
            "--hotkey",
            "--terminate_existing_session",
        ] {
            assert!(!arguments(1, "Perfy_PM").iter().any(|a| a == forbidden));
        }
    }

    #[test]
    fn the_child_policy_never_holds_the_excluded_mitigations() {
        let p = mitigation_policy();
        assert_eq!(p[0] & NEVER, 0);
        assert_ne!(p[0] & policy::PROHIBIT_DYNAMIC_CODE, 0);
        assert_ne!(p[0] & policy::BLOCK_NON_MICROSOFT_BINARIES, 0);
        assert_eq!(p[1], policy::CET_USER_SHADOW_STACKS_COMPAT);
    }

    #[test]
    fn a_launcher_refuses_a_foreign_session_name() {
        let e =
            PinnedLauncher::new(r"C:\Program Files\Perfy", "RSXTraceSession", "D:P").unwrap_err();
        assert!(matches!(e, LaunchError::Session(_)));
        assert_eq!(e.reason(), ReasonCode::NotSupported);
    }

    #[test]
    fn a_missing_executable_is_not_installed() {
        let dir = perfy_testkit::TestDir::new("presentmon-missing");
        let mut l =
            PinnedLauncher::new(dir.path().to_str().unwrap(), "perfy-test-missing", "D:P").unwrap();
        let e = l.launch(4).unwrap_err();
        assert!(matches!(e, LaunchError::NotInstalled), "{e}");
        assert_eq!(e.reason(), ReasonCode::NotPresent);
        assert!(!e.retryable());
    }

    /// A copy of a user-writable file under the pinned name is refused before anything runs: the folder is not
    /// admin-only (the first check after the path), whatever its content.
    #[test]
    fn a_copy_in_a_user_folder_is_refused_as_unsafe() {
        let dir = perfy_testkit::TestDir::new("presentmon-user-folder");
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        let text = canonical.to_str().unwrap();
        let plain = text.strip_prefix("\\\\?\\").unwrap_or(text).to_owned();
        std::fs::copy(
            std::env::current_exe().unwrap(),
            format!("{plain}\\{}", pin::FILE_NAME),
        )
        .unwrap();
        let mut l = PinnedLauncher::new(&plain, "perfy-test-userfolder", "D:P").unwrap();
        let e = l.launch(4).unwrap_err();
        assert_eq!(e.reason(), ReasonCode::UnsafeDirectoryAcl, "{e}");
        assert!(!e.retryable());
    }
}
