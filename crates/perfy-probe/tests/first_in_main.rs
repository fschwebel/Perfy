//! Item 414 (BC-3186): every shipped and probe binary, and each example that loads a vendor library or opens a
//! window, turns the loader's error dialogs off as the first statement of `main()`
//! (`perfy_win::errormode::turn_off_dialogs`, docs/design/architecture.md section 2): before
//! `SetDefaultDllDirectories`, before any mode or helper is dispatched, so no DLL load of the process can stop a thread
//! on a dialog that waits for a click.
//!
//! One copy of the check, in the smallest package that can hold it: each file is named in a literal, so a change of
//! one of them runs this package's tests too (item 341).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

/// The `main()` files, relative to the `crates` folder.
const MAINS: [&str; 10] = [
    "perfy-collector/src/main.rs",
    "perfy-broker/src/main.rs",
    "perfy-broker/src/rm_probe.rs",
    "perfy-agent/src/main.rs",
    "perfy/src/main.rs",
    "perfy-probe/src/main.rs",
    "perfy/examples/gallery/main.rs",
    "perfy-gpu-amd/examples/adlx_dump.rs",
    "perfy-gpu-amd/examples/adl_dump.rs",
    "perfy-gpu-amd/examples/power_cap_probe.rs",
];

/// The first statement of `fn main() -> ExitCode` in `text`: the first line of its body that is neither blank nor a
/// comment.
fn first_statement(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    let body = text.split_once("\nfn main() -> ExitCode {\n")?.1;
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("//"))
        .map(str::to_owned)
}

#[test]
fn every_binary_turns_the_loader_dialogs_off_first_in_main() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for file in MAINS {
        let text =
            std::fs::read_to_string(crates.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(
            first_statement(&text).as_deref(),
            Some("perfy_win::errormode::turn_off_dialogs();"),
            "{file}"
        );
    }
}

#[test]
fn the_first_statement_skips_blank_lines_and_comments() {
    let text = "use x;\n\nfn main() -> ExitCode {\n\n    // why\n    first();\n    second();\n}\n";
    assert_eq!(first_statement(text).as_deref(), Some("first();"));
    assert_eq!(
        first_statement(&text.replace('\n', "\r\n")).as_deref(),
        Some("first();")
    );
    assert_eq!(first_statement("fn helper() {}\n"), None);
}
