//! The broker service and its helpers (M4b; architecture.md §3.2, security-architecture.md §2-§5, ipc.md
//! §8-§9).
//!
//! - [`pins`]: the Ryzen Master SDK allow-list (driver, `Device.dll`, `Platform.dll`, signer).
//! - [`settings`]: the admin-only settings (the SDK folder).
//! - [`rmsdk_helper`]: `perfy-broker --helper rmsdk`, the only process that loads the SDK.
//! - [`pawnio_helper`]: `perfy-broker --helper pawnio`, the only process that loads PawnIOLib and its modules;
//!   [`pawnio_calls`] is its compile-time allow-list of module calls.
//! - [`effects`]: the service snapshots around the SDK's initialisation and their comparison.
//! - [`hub`]: the fan-out of statuses and samples to the collector connections.
//! - [`supervisor`]: the helper's life: gates, creation, record checks, side effects, restarts.
//! - [`host`]: the service and console hosts around the server and the supervisor.
//! - [`notice`]: the broker's error and Information events (review evidence, never read back).
//! - [`server`]: the broker pipe (fixed-size Hello, client identity, records out only).

pub mod effects;
pub mod host;
pub mod hub;
pub mod intel_msr;
pub mod notice;
pub mod pawnio_calls;
pub mod pawnio_helper;
pub mod pins;
pub mod rmsdk_helper;
pub mod server;
pub mod settings;
pub mod supervisor;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    /// The production lines of a source file: comment lines and the items marked `#[cfg(test)]`, each up to its
    /// own end (BC-2402: no longer up to the next `}` at column 0), are left out.
    fn production_lines(src: &str) -> Vec<String> {
        crate::source_scan_tests::without_test_items(src)
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .map(str::to_owned)
            .collect()
    }

    /// Process creations in production lines other than the helper's piped spawn.
    fn process_creations(src: &str) -> Vec<String> {
        const FORBIDDEN: [&str; 6] = [
            "process::Command",
            "CreateProcess",
            "helper::spawn(",
            "helper::spawn_in(",
            "ShellExecute",
            "WinExec",
        ];
        production_lines(src)
            .into_iter()
            .filter(|l| FORBIDDEN.iter().any(|f| l.contains(f)))
            .collect()
    }

    /// The scanner finds a creation in production code and ignores comments and test items.
    #[test]
    fn the_scanner_sees_production_code_only() {
        let src = "fn a() {\n    let c = std::process::Command::new(x);\n}\n// CreateProcessW in a comment\n\
                   #[cfg(test)]\nmod tests {\n    fn t() { std::process::Command::new(y); }\n}\n\
                   #[cfg(test)]\n#[path = \"t.rs\"]\nmod t;\nfn b() { ShellExecuteW(); }\n";
        assert_eq!(
            process_creations(src),
            [
                "    let c = std::process::Command::new(x);",
                "fn b() { ShellExecuteW(); }"
            ]
        );
    }

    /// BC-2402 (N3-SG5R-07): the production code after a one-line braced test item, a test item closed by `];` or
    /// `};`, and a multi-line attribute before `mod t;` is scanned; the old skip ran to the next `}` at column 0 and
    /// missed each of these creations.
    #[test]
    fn the_scanner_sees_the_production_code_after_each_test_item_form() {
        let forms = [
            "#[cfg(test)]\nfn t() {}\n",
            "#[cfg(test)]\nimpl A for B {}\n",
            "#[cfg(test)]\nconst T: [&str; 2] = [\n    \"a\",\n    \"b\",\n];\n",
            "#[cfg(test)]\nstatic S: S = S {\n    a: 1,\n};\n",
            "#[cfg(test)]\n#[allow(\n    clippy::unwrap_used,\n)]\nmod t;\n",
        ];
        for form in forms {
            let src = format!("{form}fn p() {{\n    CreateProcessW(after);\n}}\n");
            assert_eq!(
                process_creations(&src),
                ["    CreateProcessW(after);"],
                "{form}"
            );
        }
    }

    /// SG3B-F09: the helper's pipe ends are inheritable in the broker until `CreateProcessW` returns, so the
    /// broker binary creates no process except the helper through `perfy_win::helper::spawn_piped`, whose handle
    /// list keeps them out of any other process. Scans `main.rs`, `rmsdk.rs` and `broker/` (test files and test
    /// items excluded).
    #[test]
    fn the_broker_creates_processes_only_through_the_piped_helper_spawn() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![root.join("main.rs"), root.join("rmsdk.rs")];
        for entry in std::fs::read_dir(root.join("broker")).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
                files.push(path);
            }
        }
        let mut spawns = 0;
        for path in &files {
            let src = std::fs::read_to_string(path).unwrap();
            assert_eq!(
                process_creations(&src),
                Vec::<String>::new(),
                "{}",
                path.display()
            );
            spawns += production_lines(&src)
                .iter()
                .filter(|l| l.contains("spawn_piped("))
                .count();
        }
        assert_eq!(spawns, 1, "one helper spawn site");
    }
}
