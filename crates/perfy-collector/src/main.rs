//! `perfy-collector`: the collection service (Windows service `Perfy`, virtual account `NT SERVICE\Perfy`,
//! no administrator rights) and its non-elevated development console host.
//!
//! Commands (see [`cli::USAGE`]): `--console` runs the console host on a data directory ([`host`]; the
//! runtime plugs in through [`runtime`]; `--pipe` serves the UI pipe through [`ipc`]); `--service` is the SCM
//! entry point of the installed service ([`service`], the same host on the layout of [`layout`]); `query` reads the store of a data directory without the runtime
//! (catalogue, latest samples, history, statistics); `client` sends one request to a console host's pipe
//! ([`client_cmd`]); `doctor` reports the sources, the store, the inventory, the self-cost and recent gaps
//! ([`doctor`]; exit code 1 when it finds a problem); `diagnostics` prints the database and WAL sizes and the
//! page and freelist counts ([`diagnostics_cmd`]); `migrate` moves a data directory's store to this build's
//! format ([`migrate_cmd`]).
//!
//! Every mode first turns the loader's error dialogs off (item 414: a DLL that cannot load, a Perflib provider's
//! included, returns its error instead of a dialog that nobody in session 0 answers) and restricts the DLL search to
//! System32, then applies the collector's process mitigations
//! (`perfy_win::process::COLLECTOR_MITIGATIONS`, security-architecture.md §5, SG2-16) and reads each back. A
//! policy that cannot be set fails closed: the console commands exit with code 1, the service refuses its start
//! with an event and the service-specific code [`service::exit::MITIGATIONS`]. The console host runs under the
//! same set as the service (no test harness needs an exemption).

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod advice_cmd;
mod advice_cpu;
mod advice_drive;
#[cfg(test)]
mod advice_measure_tests;
mod advice_memo;
#[cfg(test)]
mod advice_memo_tests;
#[cfg(test)]
mod advice_points_tests;
mod advice_reads;
#[cfg(test)]
mod advice_reads_tests;
mod advice_refresh;
mod advice_timing;
mod agent_cooler;
mod agent_gpu;
mod agent_hub;
mod agent_source;
mod analytics;
mod broker_client;
mod capture;
mod cli;
mod client_cmd;
mod compare_cmd;
mod config_file;
mod datadir;
mod diagnostics_cmd;
mod doctor;
#[cfg(test)]
mod eval_spans_tests;
mod exits;
mod format;
mod frametiming;
mod host;
mod ipc;
mod label_feed;
mod layout;
mod logging;
mod migrate_cmd;
#[cfg(test)]
mod moved_runs_tests;
#[cfg(test)]
mod npu_shift_tests;
mod programdata;
mod query;
mod read_turns;
mod recompute;
mod recompute_moved;
mod relabel;
mod relabel_staying;
mod relabel_worker;
mod replay;
mod runtime;
mod service;
mod settings_control;
mod settings_file;
mod startcheck;
mod store_thread;
mod synthetic;
mod system_log;
mod timeline;
mod workload_cmd;

use std::process::ExitCode;

/// Exit code of a usage error.
const USAGE_ERROR: u8 = 2;

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("perfy-collector: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    let mitigated = perfy_win::process::apply_set(perfy_win::process::COLLECTOR_MITIGATIONS);
    let mut args = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(a) => args.push(a),
            Err(raw) => {
                eprintln!("perfy-collector: argument {raw:?} is not valid Unicode");
                return ExitCode::from(USAGE_ERROR);
            }
        }
    }
    let command = match cli::parse(&args) {
        Ok(c) => c,
        Err(cli::UsageError(message)) => {
            eprintln!("perfy-collector: {message}\n\n{}", cli::USAGE);
            return ExitCode::from(USAGE_ERROR);
        }
    };
    if let Err(why) = mitigated {
        if command == cli::Command::Service {
            std::process::exit(service::run(Some(why)));
        }
        eprintln!("perfy-collector: the process mitigations could not be set: {why}");
        return ExitCode::FAILURE;
    }
    let result = match command {
        cli::Command::Version => {
            println!("perfy-collector {}", perfy_model::build::version_text());
            Ok(())
        }
        cli::Command::Help => {
            println!(
                "perfy-collector {}: collection service and development console host\n\n{}",
                perfy_model::build::version_text(),
                cli::USAGE
            );
            Ok(())
        }
        cli::Command::Console(mut args) => {
            if args.pipe.is_none()
                && let Ok(name) = std::env::var("PERFY_PIPE")
            {
                match cli::pipe_name(&name) {
                    Ok(name) => args.pipe = Some(name),
                    Err(cli::UsageError(message)) => {
                        eprintln!("perfy-collector: PERFY_PIPE: {message}");
                        return ExitCode::from(USAGE_ERROR);
                    }
                }
            }
            if let Err(e) = perfy_win::console::install_stop_handler() {
                eprintln!("perfy-collector: Ctrl+C is not handled ({e}); stop with q and Enter");
            }
            let log = logging::console(&args.data_dir);
            logging::install_panic_hook(std::sync::Arc::clone(&log));
            let commands = host::watch_stdin();
            let should_stop = perfy_win::console::stop_requested;
            let mut skipped = Vec::new();
            let mut providers = runtime::providers(&args.source, &mut skipped);
            // #88: the broker client follows the recording switch of the host's settings, and connects only once the
            // host has read them (S6-L1).
            let recording = settings_control::RecordingSwitch::until_known();
            match (&args.broker_pipe, &args.source) {
                (Some(name), cli::Source::Native) => {
                    providers.extend(broker_client::providers(
                        broker_client::Target::Console(name.clone()),
                        &recording,
                        &mut skipped,
                    ));
                }
                // Item 619: no broker pipe, no connection; the two sources are still listed with why (as #181 for
                // PresentMon), so the window does not say the hardware sensors service is not installed.
                (None, cli::Source::Native) => {
                    providers.extend(broker_client::console_without_pipe());
                }
                _ => {}
            }
            // M8: the frames of a fixed process, with the installed PresentMon (FrameTiming feature).
            let _capture = match args.frame_target {
                Some(pid) => match frametiming::console_capture(pid) {
                    Ok((timing, provider)) => {
                        frametiming::log_notes(&timing, &log);
                        providers.push(provider);
                        Some(timing)
                    }
                    Err(e) => {
                        skipped.push(format!("provider presentmon not started: {e}"));
                        // SIDE-01: the source keeps a status with the refusal; N4-COL-07: and its reason.
                        providers.push(Box::new(perfy_collect::provider::Unstarted::new(
                            perfy_collect::frametiming::provider::SOURCE,
                            &e,
                        )));
                        None
                    }
                },
                // #181: no target, no capture; the source is still listed with why, as on the service.
                None if matches!(args.source, cli::Source::Native) => {
                    providers.push(Box::new(perfy_collect::provider::Unstarted::new(
                        perfy_collect::frametiming::provider::SOURCE,
                        &frametiming::no_target(),
                    )));
                    None
                }
                None => None,
            };
            for line in &skipped {
                log.warn("provider", line);
            }
            // A console pipe also serves the agent message set (ipc.md §1, M4a); the `agent` provider writes
            // the session values of the console session's agent.
            let agents = args.pipe.as_ref().map(|_| {
                std::sync::Arc::new(agent_hub::AgentHub::new(agent_hub::DEFAULT_CONFIGURE))
            });
            if let (Some(hub), cli::Source::Native) = (&agents, &args.source) {
                providers.extend(agent_hub::providers(hub));
            }
            // G-01: the System log's hardware-error and crash events, stored by the host's writer.
            let system_log =
                matches!(args.source, cli::Source::Native).then(system_log::Link::default);
            if let Some(link) = &system_log {
                providers.push(system_log::provider(link));
            }
            let layout = layout::Layout {
                agents,
                recording,
                system_log,
                ..layout::Layout::console()
            };
            let result = host::run_with(
                &layout,
                &args,
                providers,
                &should_stop,
                &commands,
                &mut std::io::stdout(),
                &log,
            );
            perfy_win::console::mark_stopped();
            // A fatal error is logged (and shown on standard error by the logger), not printed again.
            result.map_err(|e| {
                log.event(perfy_model::log::Level::Error, "host", &e, &[]);
                String::new()
            })
        }
        cli::Command::Service => std::process::exit(service::run(None)),
        cli::Command::Client(args) => client_cmd::run(&args, &mut std::io::stdout()),
        cli::Command::Doctor { data_dir } => datadir::prepare(&data_dir, datadir::Mode::Existing)
            .and_then(|db| {
                doctor::run(
                    &db,
                    runtime::native_factories(),
                    format::utc_now(),
                    &doctor::own_account(),
                    &|| perfy_win::exposure::check(perfy_win::exposure::PAWNIO_DEVICE),
                    &mut std::io::stdout(),
                )
            }),
        cli::Command::Diagnostics { data_dir } => {
            datadir::prepare(&data_dir, datadir::Mode::Existing)
                .and_then(|db| diagnostics_cmd::run(&db, format::utc_now()))
                .map(|text| print!("{text}"))
        }
        cli::Command::Migrate { data_dir, dry_run } => {
            datadir::prepare(&data_dir, datadir::Mode::Existing)
                .and_then(|db| migrate_cmd::run(&data_dir, &db, dry_run))
                .map(|text| print!("{text}"))
        }
        cli::Command::Query { data_dir, query } => {
            datadir::prepare(&data_dir, datadir::Mode::Existing)
                .and_then(|db| query::run(&db, &query, format::utc_now()))
                .map(|text| print!("{text}"))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("perfy-collector: {}", terminal(&e));
            }
            ExitCode::FAILURE
        }
    }
}

/// Text from providers, the store or the pipe made safe for the terminal.
fn terminal(text: &str) -> String {
    perfy_model::sanitize::text(text, perfy_model::sanitize::MAX_LINE)
}
