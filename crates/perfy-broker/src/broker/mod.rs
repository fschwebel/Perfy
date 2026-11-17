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
//! - [`helper_image`]: the copy of the broker's image the helpers run from (item 217).
//! - [`notice`]: the broker's error and Information events (review evidence, never read back).
//! - [`server`]: the broker pipe (fixed-size Hello, client identity, records out only).

pub mod effects;
pub mod helper_image;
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

/// Item 301 review F3: the store's repair version follows what the helper's judgement refuses.
#[cfg(test)]
mod rmsdk_version_tests;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::process_scan::{
        crates_root, creations, helper_spawns, linked_crate_findings, linked_crates, module_files,
        production, read, rel,
    };

    /// The broker's rule on one source file (SG3B-F09, BC-2610): every process creation, and every
    /// `perfy_win::helper` spawn function but `spawn_piped`, the helpers' creation. The production text and the
    /// rules are the collector's scanner (`perfy-collector` `tests/support/process_scan.rs`, N4-PRIV-01): comments
    /// and test items left out, each item up to its own end (BC-2402), whitespace collapsed, imports read.
    fn findings(src: &str) -> Vec<String> {
        let text = production(src);
        let mut out = creations(&text, &[]);
        out.extend(
            helper_spawns(&text)
                .into_iter()
                .filter(|s| s != "spawn_piped"),
        );
        out
    }

    /// The `spawn_piped` calls and imports of one source file.
    fn piped_spawns(src: &str) -> usize {
        helper_spawns(&production(src))
            .iter()
            .filter(|s| *s == "spawn_piped")
            .count()
    }

    /// The scanner finds a creation in production code and ignores comments and test items; std's `Command`
    /// imported in a list is one (N4-PRIV-01: the per-line scan found no name in `use std::process::{Child,
    /// Command}` with `Command::new`).
    #[test]
    fn the_scanner_sees_production_code_only() {
        let src = "fn a() {\n    let c = std::process::Command::new(x);\n}\n// CreateProcessW in a comment\n\
                   #[cfg(test)]\nmod tests {\n    fn t() { std::process::Command::new(y); }\n}\n\
                   #[cfg(test)]\n#[path = \"t.rs\"]\nmod t;\nfn b() { ShellExecuteW(); }\n\
                   use std::process::{Child, Command};\nfn c() -> Child {\n    Command::new(exe).spawn()\n}\n";
        assert_eq!(
            findings(src),
            [
                "process::Command::new(x)",
                "Command::new(x)",
                "Command::new(exe).spawn()}",
                "ShellExecuteW()",
                "process::{Child,Command}"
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
            assert_eq!(findings(&src), ["CreateProcessW(after)"], "{form}");
        }
    }

    /// N4-PRIV-01: each form of a creation other than the helpers' piped spawn is found: std's `Command` imported
    /// in a list or alone, `start_program` under another name, `spawn_with_output`, and the helper module renamed
    /// or glob-imported; the per-line scan found std's `Command` imported alone and by its path only.
    #[test]
    fn each_form_of_another_creation_is_found() {
        for (form, src) in [
            (
                "std Command imported in a list",
                "use std::process::{Child, Command};\nfn start() -> std::io::Result<Child> {\n    \
                 Command::new(exe).args(args).spawn()\n}\n",
            ),
            (
                "std Command imported alone",
                "use std::process::Command;\nfn start() {\n    let _ = Command::new(exe).spawn();\n}\n",
            ),
            (
                "start_program under another name",
                "use perfy_win::helper::start_program as start;\nfn f() {\n    let _ = start(exe, \"\", None);\n}\n",
            ),
            (
                "spawn_with_output",
                "fn f() {\n    let _ = perfy_win::helper::spawn_with_output(exe, &args, cwd, &env, &job, policy, sddl);\n}\n",
            ),
            (
                "the helper module renamed in a list",
                "use perfy_win::{helper as h, token};\nfn f() {\n    let _ = h::spawn_in(&exe, &args, &cwd, &env, None, policy);\n}\n",
            ),
            (
                "the helper module glob-imported",
                "use perfy_win::helper::*;\nfn f() {\n    let _ = spawn(&exe, &args, &cwd, &env, &job, policy);\n}\n",
            ),
            (
                "std Command by its path",
                "fn f() {\n    let _ = std::process::Command::new(exe).spawn();\n}\n",
            ),
        ] {
            assert!(!findings(src).is_empty(), "{form}");
        }
        let piped = "fn f() {\n    let _ = perfy_win::helper::spawn_piped(exe, &a, cwd, &env, &job, p, sd);\n}\n";
        assert_eq!(findings(piped), Vec::<String>::new(), "the piped spawn");
        assert_eq!(piped_spawns(piped), 1);
    }

    /// SG3B-F09 (BC-2610): the helper's pipe ends are inheritable in the broker until `CreateProcessW` returns, so
    /// the broker binary creates no process except the helper through `perfy_win::helper::spawn_piped`, whose
    /// handle list keeps them out of any other process. Scans the binary's module tree from `main.rs` (each `mod`
    /// of production code: `broker/`, `pawnio.rs` and `rmsdk.rs`; N4-PRIV-01: `pawnio.rs` was not read) and the
    /// first-party crates it links but `perfy-win` (the collector's `perfy_win_creates_processes_only_in_its_helper_module`).
    #[test]
    fn the_broker_creates_processes_only_through_the_piped_helper_spawn() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files = module_files(&src.join("main.rs"));
        let names: Vec<String> = files.iter().map(|f| rel(&src, f)).collect();
        for module in [
            "main.rs",
            "broker/mod.rs",
            "broker/supervisor.rs",
            "pawnio.rs",
            "rmsdk.rs",
        ] {
            assert!(names.iter().any(|n| n == module), "{module}: {names:?}");
        }
        for other in ["rm_probe", "wksta_diag", "msi_lint/", "setup/", "_tests.rs"] {
            assert!(
                !names.iter().any(|n| n.contains(other)),
                "{other}: {names:?}"
            );
        }
        let mut found = Vec::new();
        let mut spawns = Vec::new();
        for (path, name) in files.iter().zip(&names) {
            let text = read(path);
            found.extend(findings(&text).into_iter().map(|f| format!("{name}: {f}")));
            spawns.extend(std::iter::repeat_n(name.clone(), piped_spawns(&text)));
        }
        assert_eq!(
            found,
            Vec::<String>::new(),
            "a creation in the broker binary"
        );
        assert_eq!(spawns, ["broker/supervisor.rs"], "one helper spawn site");
        let linked = linked_crates(&crates_root(), "perfy-broker");
        assert!(
            linked.contains("perfy-model") && linked.contains("perfy-wire"),
            "{linked:?}"
        );
        assert_eq!(
            linked_crate_findings("perfy-broker"),
            Vec::<String>::new(),
            "a creation in a crate the broker links"
        );
    }
}
