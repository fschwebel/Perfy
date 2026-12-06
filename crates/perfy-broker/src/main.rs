//! `perfy-broker`: the optional LocalSystem broker service. It hosts the Ryzen Master SDK and PawnIO helper
//! processes and forwards their fixed-layout records to the collector only.
//!
//! Modes: `--service` is the service `PerfyBroker` and `--console --pipe <name>` the development host
//! ([`broker::host`]); `--helper rmsdk --sdk-dir <dir> [--reported <bits> [--unlearned <bits>]]` is the Ryzen Master helper
//! ([`broker::rmsdk_helper`]) and
//! `--helper pawnio --modules-dir <dir> --pawnio-dir <dir>` the PawnIO helper ([`broker::pawnio_helper`]), created
//! only by the broker; they are dispatched before the broker's own mitigation set, which they cannot run under
//! (MicrosoftSignedOnly would refuse the AMD and namazso DLLs); the broker sets the helpers' mitigations at creation.
//! Every mode first turns the loader's error dialogs off (item 414): a vendor DLL or a dependency that cannot load
//! returns its error instead of a dialog that nobody in session 0 answers; the helpers inherit that error mode and
//! set it again themselves.
//!
//! Third-party dependencies: `windows-sys` only (build time, feature `rmsdk` only: `cc` for the C++ shim).

// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::process::ExitCode;

mod broker;
mod pawnio;
/// The process-creation scanner of the collector's scan, one copy for the scans of the shipped binaries
/// (`broker::tests`, BC-2610, N4-PRIV-01).
#[cfg(test)]
#[path = "../../perfy-collector/tests/support/process_scan.rs"]
mod process_scan;
mod rmsdk;
#[cfg(test)]
mod source_scan_tests;

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("perfy-broker: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--helper") {
        let rest = args.get(1..).unwrap_or_default();
        return ExitCode::from(match rest.first().map(String::as_str) {
            Some("pawnio") => broker::pawnio_helper::main(rest),
            _ => broker::rmsdk_helper::main(rest),
        });
    }
    // SG2-16, security-architecture.md §5: the collector's set, before anything else runs (no Win32k disable:
    // the rmsdk helper would inherit it, SG3B-F02); a policy that cannot be set fails closed (the service
    // refuses its start with an event and code 6).
    let unmitigated = perfy_win::process::apply_set(perfy_win::process::BROKER_MITIGATIONS).err();
    match args.first().map(String::as_str) {
        // Service exit codes include 1063, beyond a u8.
        Some("--service") if args.len() == 1 => {
            std::process::exit(broker::host::service(unmitigated))
        }
        _ if unmitigated.is_some() => {
            eprintln!(
                "perfy-broker: the process mitigations could not be set: {}",
                unmitigated.unwrap_or_default()
            );
            ExitCode::FAILURE
        }
        Some("--console") => {
            ExitCode::from(broker::host::console(args.get(1..).unwrap_or_default()))
        }
        _ => {
            let mut about = String::from(
                "optional hardware sensors service (--service under the SCM; --console --pipe <name> for development)",
            );
            if !rmsdk::SHIM_MARKER.is_empty() {
                about.push_str("; ");
                about.push_str(rmsdk::SHIM_MARKER);
            }
            perfy_model::cli::stub_main(
                "perfy-broker",
                &perfy_model::build::version_text(),
                &about,
                args,
            )
        }
    }
}
