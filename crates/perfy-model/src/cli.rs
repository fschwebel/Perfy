//! Minimal command-line handling shared by the Perfy binaries until the full parser lands.

use std::process::ExitCode;

/// Handles `--version` and `--help` for a binary whose commands are not implemented yet.
///
/// Returns success for `--version`, `--help` or no argument, and exit code 2 (usage error) otherwise.
pub fn stub_main(
    name: &str,
    version: &str,
    about: &str,
    args: impl IntoIterator<Item = String>,
) -> ExitCode {
    let args: Vec<String> = args.into_iter().collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("{name} {version}");
            ExitCode::SUCCESS
        }
        None | Some("--help" | "-h") => {
            println!("{name} {version}: {about}\n\nNo commands are implemented yet.");
            ExitCode::SUCCESS
        }
        Some(other) => {
            // Debug formatting escapes control characters from the argument.
            eprintln!("{name}: {other:?} is not implemented yet");
            ExitCode::from(2)
        }
    }
}
