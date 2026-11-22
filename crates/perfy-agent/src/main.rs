//! `perfy-agent`: the per-user agent (reader account only; architecture.md §2, §3.3, §6).
//!
//! The HKLM Run value starts `perfy-agent.exe --supervise` at logon: the supervisor ([`supervisor`]) keeps one
//! worker ([`worker`]) running in the session, which connects to the collector's agent pipe ([`link`]) and sends
//! what the sources read. Every mode first turns the loader's error dialogs off (item 414: a GPU vendor library
//! or a dependency that cannot load returns its error instead of a dialog; the worker inherits that error mode) and
//! restricts the DLL search to System32, then applies the agent's process
//! mitigations (`perfy_win::process::AGENT_MITIGATIONS`) and reads each back; a mitigation that cannot be set
//! ends the process ([`exit::FAILED`]). The supervisor and the worker then refuse to run elevated or as a
//! non-reader ([`checks`], [`exit::REFUSED`]).
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`, `perfy-wire`, `perfy-ipc`, `perfy-gpu-amd`, `perfy-gpu-nvidia`.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![windows_subsystem = "windows"]

mod args;
mod checks;
mod contain;
mod cooler;
mod gpu;
mod gpus;
mod link;
mod logging;
mod nvidia;
mod preflight;
mod sources;
mod stop;
mod supervisor;
mod worker;

/// The process-creation scanner of the collector's scan, one copy for the scans of the shipped binaries
/// (`supervisor::tests`, BC-2610, N4-PRIV-02).
#[cfg(test)]
#[path = "../../perfy-collector/tests/support/process_scan.rs"]
mod process_scan;
#[cfg(test)]
mod source_scan_tests;

use std::process::ExitCode;

/// Exit codes of the supervisor and the worker.
pub mod exit {
    /// Ended normally (end of session, close request, maintenance notice).
    pub const OK: u8 = 0;
    /// A failure; the supervisor restarts a worker that ends with it.
    pub const FAILED: u8 = 1;
    /// A usage error.
    pub const USAGE: u8 = 2;
    /// The agent must not run here: elevated token, not a reader (also when a denied pipe open makes the worker
    /// run the start check again and it fails). Never restarted. Not 3, the code of the C runtime's `abort`
    /// without fault reporting (`_exit(3)`), which a vendor library of the worker can give: the supervisor
    /// restarts a worker that ends with 3 (item 292 follow-up review I-8; it was 3 until then).
    pub const REFUSED: u8 = 5;
    /// Another supervisor holds the session's mutex.
    pub const ALREADY_RUNNING: u8 = 4;
}

/// `--probe-nvml <file>` (CP.1): the read-only NVML report through the production loader, written to a new file
/// (never overwritten: `perfy_win::outfile::write_new`). The loader refuses an elevated process, which the report
/// then shows.
fn probe_nvml(path: &str) -> u8 {
    let report = match perfy_gpu_nvidia::monitor::Options::for_this_process() {
        Ok(opts) => perfy_gpu_nvidia::report::probe(&opts, &perfy_model::build::version_text()),
        Err(e) => {
            eprintln!("perfy-agent: {e}");
            return exit::FAILED;
        }
    };
    match perfy_win::outfile::write_new(path, report.as_bytes()) {
        Ok(()) => exit::OK,
        Err(e) => {
            eprintln!("perfy-agent: cannot write {path}: {e}");
            exit::FAILED
        }
    }
}

/// `--preflight <file>` (item 166): the read-only preflight report ([`preflight`]), written to a new file (never
/// overwritten). Exit 0 when written, 1 when the file cannot be written; failed checks are in the report.
fn run_preflight(path: &str) -> u8 {
    let report = preflight::render(&preflight::gather(), &perfy_model::build::version_text());
    match perfy_win::outfile::write_new(path, report.as_bytes()) {
        Ok(()) => exit::OK,
        Err(e) => {
            eprintln!("perfy-agent: cannot write {path}: {e}");
            exit::FAILED
        }
    }
}

/// The agent's sources, each built on its own thread (AGENTS.md §15): the session values, BitLocker (a shell
/// property store that may be slow), the `.wslconfig` state, the displays, the Xbox Game Bar, the refresh rate of the
/// foreground window's display, the cooler and the GPU.
fn sources(
    resumed: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    log: &std::sync::Arc<perfy_model::log::Logger>,
) -> link::Sources {
    use perfy_wire::agent::AgentMessage;
    use sources::{Parts, SessionSource};
    let (resumed, log) = (std::sync::Arc::clone(resumed), std::sync::Arc::clone(log));
    let nvml_block = nvidia::Block::default();
    vec![
        contain::Spec {
            name: "session",
            make: Box::new(|| {
                Ok(Box::new(SessionSource::with(Parts::SESSION)) as Box<dyn link::Source>)
            }),
            status: None,
        },
        contain::Spec {
            name: "bitlocker",
            make: Box::new(|| {
                Ok(Box::new(SessionSource::with(Parts::BITLOCKER)) as Box<dyn link::Source>)
            }),
            status: None,
        },
        contain::Spec {
            name: "wsl",
            make: Box::new(|| {
                Ok(Box::new(SessionSource::with(Parts::WSL)) as Box<dyn link::Source>)
            }),
            status: None,
        },
        contain::Spec {
            name: "displays",
            make: Box::new(|| {
                Ok(Box::new(SessionSource::with(Parts::DISPLAYS)) as Box<dyn link::Source>)
            }),
            status: None,
        },
        // Item 395: the Xbox Game Bar's installation, a package query of the user's own.
        contain::Spec {
            name: "game_bar",
            make: Box::new(|| {
                Ok(Box::new(SessionSource::with(Parts::GAME_BAR)) as Box<dyn link::Source>)
            }),
            status: None,
        },
        // Item 406: the refresh rate of the display that shows the foreground window, a display-driver query of its
        // own (a slow driver stalls only this read).
        contain::Spec {
            name: "refresh",
            make: Box::new(|| {
                Ok(Box::new(SessionSource::with(Parts::REFRESH)) as Box<dyn link::Source>)
            }),
            status: None,
        },
        contain::Spec {
            name: "cooler",
            make: Box::new(|| Ok(Box::new(cooler::CoolerSource::real()) as Box<dyn link::Source>)),
            status: Some(AgentMessage::CoolerStatus),
        },
        contain::Spec {
            name: "gpu",
            // The AMD and NVIDIA GPU sources, merged into the one GPU declaration and status (CP.1), built on
            // this source's own thread: their vendor sessions (ADLX, ADL, NVML) are opened, used and dropped
            // there. After a panic the merged source is dropped (each vendor session ends: ADLXTerminate or
            // nvmlShutdown, then its verified DLL is freed and leaves the loaded-files registry) before it is
            // built again; an NVML block (a foreign module that came with NVML and stays) survives the rebuild.
            make: Box::new(move || {
                let mut vendors = Vec::new();
                match perfy_gpu_amd::dump::Options::for_this_process() {
                    Ok(opts) => {
                        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        let source = gpu::GpuSource::new(
                            opts,
                            std::sync::Arc::clone(&flag),
                            std::sync::Arc::clone(&log),
                        );
                        vendors.push(gpus::Vendor::new("adlx", Box::new(source), flag));
                    }
                    Err(e) => log.warn("adlx", &format!("no AMD GPU source: {e}")),
                }
                match perfy_gpu_nvidia::monitor::Options::for_this_process() {
                    Ok(opts) => {
                        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        let source = nvidia::NvidiaSource::with_block(
                            opts,
                            std::sync::Arc::clone(&flag),
                            std::sync::Arc::clone(&log),
                            std::sync::Arc::clone(&nvml_block),
                        );
                        vendors.push(gpus::Vendor::new("nvml", Box::new(source), flag));
                    }
                    Err(e) => log.warn("nvml", &format!("no NVIDIA GPU source: {e}")),
                }
                if vendors.is_empty() {
                    return Err("no GPU source: neither ADLX nor NVML can run here".to_owned());
                }
                Ok(Box::new(gpus::GpuSources::new(
                    std::sync::Arc::clone(&resumed),
                    vendors,
                )) as Box<dyn link::Source>)
            }),
            status: Some(AgentMessage::GpuStatus),
        },
    ]
}

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("perfy-agent: cannot restrict the DLL search path: {e}");
        return ExitCode::from(exit::FAILED);
    }
    if let Err(why) = perfy_win::process::apply_set(perfy_win::process::AGENT_MITIGATIONS) {
        eprintln!("perfy-agent: the process mitigations could not be set: {why}");
        return ExitCode::from(exit::FAILED);
    }
    let mut raw = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(a) => raw.push(a),
            Err(bad) => {
                eprintln!("perfy-agent: argument {bad:?} is not valid Unicode");
                return ExitCode::from(exit::USAGE);
            }
        }
    }
    let command = match args::parse(&raw) {
        Ok(c) => c,
        Err(args::UsageError(message)) => {
            eprintln!("perfy-agent: {message}\n\n{}", args::USAGE);
            return ExitCode::from(exit::USAGE);
        }
    };
    // `Some(replace)`: the supervisor; `None`: the worker.
    let (target, supervise) = match command {
        args::Command::Version => {
            println!("perfy-agent {}", perfy_model::build::version_text());
            return ExitCode::SUCCESS;
        }
        args::Command::Help => {
            println!(
                "perfy-agent {}: per-user agent\n\n{}",
                perfy_model::build::version_text(),
                args::USAGE
            );
            return ExitCode::SUCCESS;
        }
        args::Command::ProbeNvml(path) => return ExitCode::from(probe_nvml(&path)),
        args::Command::Preflight(path) => return ExitCode::from(run_preflight(&path)),
        args::Command::Supervise { target, replace } => (target, Some(replace)),
        args::Command::Worker(t) => (t, None),
    };
    // The installed agent logs to the user's own folder too, once its start check passed (R9-F01: a refused start
    // writes to standard error only); a console-host agent (development, tests) to standard error only.
    let dir = logging::user_log_dir();
    let files = match (&target, supervise, dir.as_deref()) {
        (args::Target::Console(_), _, _) | (_, _, None) => None,
        (args::Target::Service, Some(_), Some(dir)) => Some((logging::FILE_PREFIX, dir)),
        (args::Target::Service, None, Some(dir)) => Some((logging::WORKER_FILE_PREFIX, dir)),
    };
    let console = matches!(target, args::Target::Console(_));
    let log = match logging::after_check(files, || checks::this_process(console)) {
        Ok(log) => log,
        Err((log, refusal)) => {
            log.error("agent", &format!("not started: {refusal}"));
            return ExitCode::from(exit::REFUSED);
        }
    };
    logging::install_panic_hook(std::sync::Arc::clone(&log));
    let code = if let Some(replace) = supervise {
        supervisor::run(&target, replace, &log)
    } else {
        let resumed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        worker::run(&target, sources(&resumed, &log), &resumed, &log)
    };
    ExitCode::from(code)
}
