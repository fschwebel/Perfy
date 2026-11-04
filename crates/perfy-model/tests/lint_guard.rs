//! The panic lints of AGENTS.md section 15 stay on for shipped code (BC-810, LINT-2).
//!
//! `clippy::unwrap_used`, `clippy::expect_used` and `clippy::panic` are denied once, in `[workspace.lints.clippy]`
//! of the root `Cargo.toml`. Every shipped crate takes the workspace lints (`[lints] workspace = true`) and its
//! roots allow the three lints in unit tests only (`cfg_attr(test, allow(..))`); the targets that ship nothing
//! (integration tests, examples, test helper binaries, build scripts) allow them at their root. The crates that ship
//! nothing (perfy-testkit, perfy-elevated-tests, xtask) keep their own `[lints]` tables: the workspace's, without the
//! three. Removing the deny, or a shipped crate or root leaving it, would let the gate pass while a panic on external
//! input came back, so all of it is asserted here; every crate of `crates/` is in one of the lists, so a new crate is
//! classified.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

const LINTS: [&str; 3] = [
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::panic",
];

/// The shipped crates: they take the workspace lints.
const SHIPPED: &[&str] = &[
    "perfy",
    "perfy-agent",
    "perfy-analyze",
    "perfy-broker",
    "perfy-collect",
    "perfy-collector",
    "perfy-gpu-amd",
    "perfy-gpu-nvidia",
    "perfy-ipc",
    "perfy-model",
    "perfy-probe",
    "perfy-replay",
    "perfy-store",
    "perfy-win",
    "perfy-wire",
];

/// The manifests of the crates that ship nothing (repository-relative): their own `[lints]` tables.
const UNSHIPPED: &[&str] = &[
    "crates/perfy-elevated-tests/Cargo.toml",
    "crates/perfy-testkit/Cargo.toml",
    "xtask/Cargo.toml",
];

/// The shipped roots (crate directory, root file under `src`) whose unit tests may use the lints. The custom-action
/// DLL (`perfy-broker` `src/setup/lib.rs`) denies them in its unit tests too, so it is not listed.
const ROOTS: &[(&str, &str)] = &[
    ("perfy", "lib.rs"),
    ("perfy", "main.rs"),
    ("perfy-agent", "main.rs"),
    ("perfy-analyze", "lib.rs"),
    ("perfy-broker", "main.rs"),
    ("perfy-broker", "msi_lint/main.rs"),
    ("perfy-broker", "rm_probe.rs"),
    ("perfy-collect", "lib.rs"),
    ("perfy-collector", "main.rs"),
    ("perfy-gpu-amd", "lib.rs"),
    ("perfy-gpu-nvidia", "lib.rs"),
    ("perfy-ipc", "lib.rs"),
    ("perfy-model", "lib.rs"),
    ("perfy-probe", "main.rs"),
    ("perfy-replay", "lib.rs"),
    ("perfy-store", "lib.rs"),
    ("perfy-win", "lib.rs"),
    ("perfy-wire", "lib.rs"),
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn read(rel: &str) -> String {
    let path = repo().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The `key = value` lines of the TOML table `[name]` of `text`, trimmed and without comments, up to the next
/// table header; `None` without the table.
fn table(text: &str, name: &str) -> Option<Vec<String>> {
    let header = format!("[{name}]");
    let mut lines = text.lines().skip_while(|l| l.trim() != header);
    lines.next()?;
    Some(
        lines
            .take_while(|l| !l.trim_start().starts_with('['))
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect(),
    )
}

/// The `name = "deny"` line of a clippy lint.
fn deny_line(lint: &str) -> String {
    format!("{} = \"deny\"", lint.trim_start_matches("clippy::"))
}

/// Whether the workspace table denies every panic lint; the reason when not.
fn workspace_denies(cargo_toml: &str) -> Result<(), String> {
    let clippy =
        table(cargo_toml, "workspace.lints.clippy").ok_or("no [workspace.lints.clippy] table")?;
    for lint in LINTS {
        if !clippy.contains(&deny_line(lint)) {
            return Err(format!(
                "`{lint}` is not denied in [workspace.lints.clippy]"
            ));
        }
    }
    Ok(())
}

/// Whether a crate's manifest takes the workspace lints and nothing else; the reason when not.
fn takes_workspace_lints(cargo_toml: &str) -> Result<(), String> {
    match table(cargo_toml, "lints") {
        Some(lines) if lines == ["workspace = true"] => Ok(()),
        Some(lines) => Err(format!("[lints] is {lines:?}, not `workspace = true`")),
        None => Err("no [lints] table".to_owned()),
    }
}

/// Whether a crate that ships nothing has the workspace's lints except the panic lints; the reason when not.
fn has_the_workspace_lints_without_the_panic_lints(
    workspace: &str,
    cargo_toml: &str,
) -> Result<(), String> {
    let want_rust = table(workspace, "workspace.lints.rust").unwrap_or_default();
    let panic: Vec<String> = LINTS.iter().map(|l| deny_line(l)).collect();
    let want_clippy: Vec<String> = table(workspace, "workspace.lints.clippy")
        .unwrap_or_default()
        .into_iter()
        .filter(|l| !panic.contains(l))
        .collect();
    let got_rust = table(cargo_toml, "lints.rust").ok_or("no [lints.rust] table")?;
    let got_clippy = table(cargo_toml, "lints.clippy").ok_or("no [lints.clippy] table")?;
    if got_rust != want_rust {
        return Err(format!(
            "[lints.rust] is {got_rust:?}, the workspace has {want_rust:?}"
        ));
    }
    if got_clippy != want_clippy {
        return Err(format!(
            "[lints.clippy] is {got_clippy:?}, the workspace without the panic lints has {want_clippy:?}"
        ));
    }
    Ok(())
}

/// The inner attributes and comments at the top of a root file: everything before the first item.
fn header(source: &str) -> String {
    let mut out = String::new();
    for line in source.lines() {
        let t = line.trim_start();
        let is_item = ["pub ", "mod ", "use ", "fn ", "const ", "static ", "#["]
            .iter()
            .any(|p| t.starts_with(p));
        if is_item {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Whether `head` allows the lints under `cfg_attr(test, ..)` and nowhere else; the reason when not.
fn allows_in_unit_tests_only(head: &str) -> Result<(), String> {
    let test_allow = head
        .find("cfg_attr(test, allow(")
        .and_then(|i| head.get(i..))
        .and_then(|rest| rest.split(")]").next())
        .ok_or("the lints are not allowed under `cfg_attr(test, ..)`")?;
    if !LINTS.iter().all(|l| test_allow.contains(l)) {
        return Err("the lints are not allowed under `cfg_attr(test, ..)`".to_owned());
    }
    for block in head.split("#![allow(").skip(1) {
        let block = block.split(")]").next().unwrap_or_default();
        if let Some(lint) = LINTS.iter().find(|l| block.contains(**l)) {
            return Err(format!("`{lint}` is allowed outside unit tests"));
        }
    }
    Ok(())
}

#[test]
fn the_workspace_denies_the_panic_lints() {
    if let Err(why) = workspace_denies(&read("Cargo.toml")) {
        panic!("Cargo.toml: {why}");
    }
}

#[test]
fn every_shipped_crate_takes_the_workspace_lints_and_every_crate_is_classified() {
    for krate in SHIPPED {
        let rel = format!("crates/{krate}/Cargo.toml");
        if let Err(why) = takes_workspace_lints(&read(&rel)) {
            panic!("{rel}: {why}");
        }
    }
    let workspace = read("Cargo.toml");
    for rel in UNSHIPPED {
        if let Err(why) = has_the_workspace_lints_without_the_panic_lints(&workspace, &read(rel)) {
            panic!("{rel}: {why}");
        }
    }
    let mut found: Vec<String> = std::fs::read_dir(repo().join("crates"))
        .expect("read crates")
        .flatten()
        .filter(|e| e.path().join("Cargo.toml").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    let mut listed: Vec<String> = SHIPPED.iter().map(|k| (*k).to_owned()).collect();
    listed.extend(
        UNSHIPPED
            .iter()
            .filter_map(|m| m.strip_prefix("crates/")?.strip_suffix("/Cargo.toml"))
            .map(str::to_owned),
    );
    listed.sort();
    assert_eq!(
        found, listed,
        "every crate of crates/ is shipped or listed as shipping nothing"
    );
}

#[test]
fn the_shipped_roots_allow_the_panic_lints_in_unit_tests_only() {
    for (krate, file) in ROOTS {
        let rel = format!("crates/{krate}/src/{file}");
        if let Err(why) = allows_in_unit_tests_only(&header(&read(&rel))) {
            panic!("{rel}: {why}");
        }
    }
}

#[test]
fn a_manifest_or_header_without_the_lints_is_refused() {
    assert!(workspace_denies("[workspace.lints.clippy]\nunwrap_used = \"deny\"\n").is_err());
    let warn = "[workspace.lints.clippy]\nunwrap_used = \"deny\"\nexpect_used = \"deny\"\npanic = \"warn\"\n";
    assert!(workspace_denies(warn).is_err());
    let full = "[workspace.lints.rust]\nx = \"deny\"\n\n[workspace.lints.clippy]\n# c\nd = \"deny\"\n\
                unwrap_used = \"deny\"\nexpect_used = \"deny\"\npanic = \"deny\"\n\n[profile.release]\n";
    assert_eq!(workspace_denies(full), Ok(()));
    assert_eq!(takes_workspace_lints("[lints]\nworkspace = true\n"), Ok(()));
    assert!(takes_workspace_lints("[package]\nname = \"x\"\n").is_err());
    assert!(takes_workspace_lints("[lints.clippy]\nunwrap_used = \"allow\"\n").is_err());
    let own = "[lints.rust]\nx = \"deny\"\n\n[lints.clippy]\nd = \"deny\"\n";
    assert_eq!(
        has_the_workspace_lints_without_the_panic_lints(full, own),
        Ok(())
    );
    let stale = "[lints.rust]\nx = \"deny\"\n\n[lints.clippy]\n";
    assert!(has_the_workspace_lints_without_the_panic_lints(full, stale).is_err());
    let unit_tests = "#![forbid(unsafe_code)]\n\
                      #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]\n";
    assert_eq!(allows_in_unit_tests_only(unit_tests), Ok(()));
    assert!(allows_in_unit_tests_only("#![forbid(unsafe_code)]\n").is_err());
    let everywhere = format!("{unit_tests}#![allow(clippy::expect_used)]\n");
    assert!(allows_in_unit_tests_only(&everywhere).is_err());
}
