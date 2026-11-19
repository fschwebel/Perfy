//! Dependency inventory check: the number of third-party crates that cargo-vet certifies for the Windows
//! target must equal the count recorded in `docs/security/dependencies.md` (section 10.1, line
//! `vetted-crates: N`). A difference means that a crate entered or left without going through the dependency
//! policy, or that the set of crates resolved for the Windows target changed silently.
//!
//! `Cargo.lock` lists the crates of every platform (wayland, x11, android and others once the UI stack is
//! in), so the count comes from `cargo metadata --filter-platform`, the graph cargo-vet checks.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// The only target Perfy builds for (`.cargo/config.toml`).
pub const TARGET: &str = "x86_64-pc-windows-msvc";

/// cargo-vet (0.10.2, 0.10.3) does not apply `[build] target` to its `cargo metadata` call: this argument restricts
/// its graph to the Windows target, like cargo-deny's `[graph] targets`.
pub const VET_PLATFORM_FILTER: &str = "--cargo-arg=--filter-platform=x86_64-pc-windows-msvc";

/// Number of distinct third-party package ids (registry or git sources) in `cargo metadata` JSON output.
/// First-party workspace crates have `path+file://` ids and are not counted.
pub fn third_party_count(metadata_json: &str) -> usize {
    const KEY: &str = "\"id\":\"";
    let mut ids = BTreeSet::new();
    let mut rest = metadata_json;
    while let Some(at) = rest.find(KEY) {
        rest = &rest[at + KEY.len()..];
        let Some(end) = rest.find('"') else { break };
        let id = &rest[..end];
        if id.starts_with("registry+") || id.starts_with("sparse+") || id.starts_with("git+") {
            ids.insert(id);
        }
        rest = &rest[end..];
    }
    ids.len()
}

/// The count recorded in the dependency document.
pub fn recorded_count(doc: &str) -> Option<usize> {
    doc.lines().find_map(|line| {
        line.trim()
            .trim_matches('`')
            .strip_prefix("vetted-crates: ")?
            .trim()
            .parse()
            .ok()
    })
}

/// `cargo metadata` for the Windows target, with every feature (as cargo-vet and cargo-deny resolve it).
fn windows_metadata(repo: &Path) -> Result<String, String> {
    let out = crate::gaterun::output_within(
        Command::new(env!("CARGO"))
            .args([
                "metadata",
                "--format-version",
                "1",
                "--locked",
                "--offline",
                "--all-features",
                "--filter-platform",
                TARGET,
            ])
            .current_dir(repo),
        crate::gaterun::TOOL_LIMIT,
    )
    .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| "cargo metadata output is not UTF-8".to_owned())
}

pub fn problems(repo: &Path) -> Vec<String> {
    let metadata = match windows_metadata(repo) {
        Ok(text) => text,
        Err(e) => return vec![e],
    };
    let doc = match std::fs::read_to_string(repo.join("docs/security/dependencies.md")) {
        Ok(text) => text,
        Err(e) => return vec![format!("docs/security/dependencies.md: {e}")],
    };
    let Some(recorded) = recorded_count(&doc) else {
        return vec!["docs/security/dependencies.md has no `vetted-crates: N` line".to_owned()];
    };
    let actual = third_party_count(&metadata);
    if actual == recorded {
        Vec::new()
    } else {
        vec![format!(
            "{TARGET} resolves {actual} third-party crates, docs/security/dependencies.md records {recorded}"
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_and_git_ids_are_counted_once_and_path_ids_are_not() {
        let metadata = concat!(
            r#"{"packages":[{"name":"cc","id":"registry+https://github.com/rust-lang/crates.io-index#cc@1.4.7","#,
            r#""dependencies":[{"name":"shlex","source":"registry+https://github.com/rust-lang/crates.io-index"}]},"#,
            r#"{"name":"amd-adlx","id":"git+https://example.invalid/adlx?rev=1#amd-adlx@0.1.0"},"#,
            r#"{"name":"perfy-store","id":"path+file:///X:/repo/crates/perfy-store#0.1.0"}],"#,
            r#""resolve":{"nodes":[{"id":"registry+https://github.com/rust-lang/crates.io-index#cc@1.4.7","deps":[]}]}}"#,
        );
        assert_eq!(third_party_count(metadata), 2);
    }

    #[test]
    fn the_recorded_count_is_read_from_its_line() {
        assert_eq!(
            recorded_count(
                "text

`vetted-crates: 11`

| table |"
            ),
            Some(11)
        );
        assert_eq!(recorded_count("no count here"), None);
    }

    #[test]
    fn the_vet_filter_names_the_build_target() {
        assert!(VET_PLATFORM_FILTER.ends_with(TARGET));
    }
}
