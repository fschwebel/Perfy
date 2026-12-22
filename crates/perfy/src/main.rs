//! `perfy`: the user interface (egui) and the command-line clients (`report`, `export`, `mark`, `run`; `doctor`
//! is `perfy-collector doctor`). It talks to the collector over the UI pipe only. Without arguments it opens the window,
//! as the Start-menu shortcut does (it carries no arguments, SG2-30; B2-F04).

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

use perfy::ui;
use std::process::ExitCode;

fn main() -> ExitCode {
    // Item 414: a DLL that cannot load (a graphics driver's included) returns its error instead of a dialog; the
    // programs this process starts for the user get the error mode they would get without Perfy.
    perfy_win::errormode::turn_off_dialogs();
    // Before any window, OpenGL or EGL library is loaded (DEP-4).
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("perfy: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    let mut args = std::env::args().skip(1).peekable();
    if opens_window(args.peek().map(String::as_str)) {
        if args.peek().is_some() {
            args.next();
        }
        // Item 266: the box of a window that stopped advises by where a panic happened, which only a panic hook
        // sees (`ui::start::record_panics`).
        ui::start::record_panics();
        let options = match parse_ui_args(args) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("perfy ui: {e}");
                return ExitCode::from(2);
            }
        };
        return match ui::run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                // S-F13 (item 266): the Start menu starts this process without a console, so the line on standard
                // error is read by nobody; the box says it where someone can see it (`ui::start::report`).
                ui::start::report(&e, &mut std::io::stderr(), ui::start::show);
                ExitCode::FAILURE
            }
        };
    }
    let args: Vec<String> = args.collect();
    if let Some(code) = perfy::cli::dispatch(&args) {
        return code;
    }
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("perfy {}", perfy_model::build::version_text());
            ExitCode::SUCCESS
        }
        // Item 447: an unknown command is a usage error that names the help (it said "is not implemented
        // yet"). Debug formatting escapes control characters from the argument.
        other => {
            eprintln!(
                "perfy: unknown command {:?}\n(run perfy --help for the commands)",
                other.unwrap_or("")
            );
            ExitCode::from(2)
        }
    }
}

/// Whether the first argument selects the window: none at all (the Start-menu shortcut) or `ui`.
fn opens_window(first: Option<&str>) -> bool {
    matches!(first, None | Some("ui"))
}

/// `perfy ui [--pipe <console-host pipe>] [--test-instance perfy-test-<id>]`; both are honoured by debug builds
/// only (`--test-instance` is the single-instance test seam, `perfy::ui::single`).
fn parse_ui_args(mut args: impl Iterator<Item = String>) -> Result<ui::UiOptions, String> {
    let mut options = ui::UiOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pipe" => {
                let name = args.next().ok_or("--pipe needs a pipe name")?;
                options.pipe = Some(name);
            }
            "--test-instance" => {
                let name = args.next().ok_or("--test-instance needs a name")?;
                options.test_instance = Some(ui::single::test_instance_name(&name)?);
            }
            other => {
                return Err(format!(
                    "unknown argument {:?}",
                    perfy_model::sanitize::text(other, 64)
                ));
            }
        }
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::opens_window;

    #[test]
    fn no_argument_and_ui_open_the_window_and_commands_do_not() {
        assert!(opens_window(None));
        assert!(opens_window(Some("ui")));
        for other in [
            "--help",
            "help",
            "--version",
            "-V",
            "report",
            "export",
            "mark",
            "run",
            "status",
            "doctor",
            "no-such-command",
            "",
        ] {
            assert!(!opens_window(Some(other)), "{other:?}");
        }
    }
}
