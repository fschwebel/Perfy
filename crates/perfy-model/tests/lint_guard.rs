//! The panic lints of AGENTS.md section 15 stay on in the crates that carry them (BC-810).
//!
//! Each crate root of the list denies `clippy::unwrap_used`, `clippy::expect_used` and `clippy::panic` for shipped
//! code, and allows them in unit tests only (`cfg_attr(test, allow(..))`). Removing the attribute would let the
//! gate pass while a panic on external input came back, so the attributes are asserted here. A later run adds the
//! crates that do not carry the lint yet; do not shorten the list.

use std::path::Path;

/// The crate roots (crate directory, root file) that carry the lints.
const ROOTS: &[(&str, &str)] = &[("perfy-model", "lib.rs"), ("perfy-wire", "lib.rs")];

const LINTS: [&str; 3] = [
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::panic",
];

/// The inner attributes at the top of a root file: everything before the first item.
fn header(source: &str) -> String {
    let mut out = String::new();
    for line in source.lines() {
        let t = line.trim_start();
        let is_item = ["pub ", "mod ", "use ", "fn ", "const ", "static "]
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

/// Whether `head` denies every lint and allows them under `cfg_attr(test, ..)`; the reason when not.
fn check(head: &str) -> Result<(), String> {
    let deny = head
        .find("#![deny(")
        .ok_or("no `#![deny(` in the crate header")?;
    let deny_block = head
        .get(deny..)
        .and_then(|rest| rest.split(")]").next())
        .unwrap_or_default();
    for lint in LINTS {
        if !deny_block.contains(lint) {
            return Err(format!("`{lint}` is not denied"));
        }
    }
    let test_allow = head
        .find("cfg_attr(")
        .and_then(|i| head.get(i..))
        .unwrap_or_default();
    if !test_allow.contains("test,") || !LINTS.iter().all(|l| test_allow.contains(l)) {
        return Err("the lints are not allowed under `cfg_attr(test, ..)`".to_owned());
    }
    Ok(())
}

#[test]
fn the_crate_roots_deny_the_panic_lints_for_shipped_code() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (krate, file) in ROOTS {
        let path = crates.join(krate).join("src").join(file);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        if let Err(why) = check(&header(&source)) {
            panic!("{krate}/src/{file}: {why}");
        }
    }
}

#[test]
fn a_header_without_the_lints_is_refused() {
    let without = "#![forbid(unsafe_code)]\n#![deny(clippy::unwrap_used)]\n";
    assert!(check(without).is_err());
    let no_test_allow = "#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]\n";
    assert!(check(no_test_allow).is_err());
    let full = "#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]\n\
                #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]\n";
    assert_eq!(check(full), Ok(()));
}
