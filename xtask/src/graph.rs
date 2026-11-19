//! Dependency-graph policy: every shipped binary may link only the crates on its allow-list.
//!
//! The allow-lists mirror `docs/security/dependencies.md`. Adding a crate here requires the full
//! dependency policy (justification, cargo-vet certification, cargo-deny allow-list, cooldown).
//!
//! Test-support features ([`TEST_FEATURES`]) are enabled only from dev-dependencies: no shipped tree may resolve
//! them (R28-F01).

use std::collections::BTreeSet;
use std::process::Command;

/// Crates a package may link, its own package included. `edges` are the `cargo tree` edge kinds checked:
/// normal and build dependencies for the shipped binaries; also dev-dependencies for the elevated test
/// crate, which must have none (its binaries run as an administrator).
pub struct Policy {
    pub package: &'static str,
    pub edges: &'static str,
    pub allowed: &'static [&'static str],
}

pub const POLICIES: &[Policy] = &[
    Policy {
        package: "perfy-collector",
        edges: "normal,build",
        allowed: &[
            "perfy-collector",
            "perfy-model",
            "perfy-win",
            "windows-sys",
            "windows-link",
            "perfy-wire",
            "perfy-replay",
            "perfy-collect",
            "perfy-store",
            "perfy-analyze",
            "perfy-ipc",
            // perfy-store: bundled SQLite (docs/security/dependencies.md section 10.4); build-time crates included,
            // because the edges checked are normal and build.
            "rusqlite",
            "libsqlite3-sys",
            "bitflags",
            "smallvec",
            "fallible-iterator",
            "fallible-streaming-iterator",
            "cc",
            "find-msvc-tools",
            "shlex",
            "pkg-config",
            "vcpkg",
        ],
    },
    Policy {
        // What the broker links: windows-sys only, whatever the features.
        package: "perfy-broker",
        edges: "normal",
        allowed: &[
            "perfy-broker",
            "perfy-model",
            "perfy-win",
            "perfy-wire",
            "windows-sys",
            "windows-link",
        ],
    },
    Policy {
        // Build time: feature `rmsdk` compiles the first-party C++ shim with cc (M0b.3,
        // docs/security/dependencies.md section 2); cc and its two dependencies are already certified for
        // libsqlite3-sys and run no build script of their own.
        package: "perfy-broker",
        edges: "normal,build",
        allowed: &[
            "perfy-broker",
            "perfy-model",
            "perfy-win",
            "perfy-wire",
            "windows-sys",
            "windows-link",
            "cc",
            "find-msvc-tools",
            "shlex",
        ],
    },
    Policy {
        package: "perfy-agent",
        edges: "normal,build",
        allowed: &[
            "perfy-agent",
            "perfy-model",
            "perfy-win",
            "windows-sys",
            "windows-link",
            "perfy-wire",
            "perfy-ipc",
            "perfy-gpu-amd",
            // NVML through hand-written declarations (CP.1, DEC-123): first-party, no dependency of its own.
            "perfy-gpu-nvidia",
            // AMD's MIT ADLX bindings (types and vtables only; git source pinned to a full SHA, own audit M4a.0):
            // no build script, no proc-macro, no dependency (docs/security/dependencies.md section 10.4).
            "amd-adlx",
        ],
    },
    Policy {
        package: "perfy",
        edges: "normal,build",
        allowed: &[
            "perfy",
            "perfy-model",
            "perfy-win",
            "windows-sys",
            "windows-link",
            "perfy-wire",
            "perfy-ipc",
            "perfy-analyze",
            "perfy-replay",
            // UI stack (M5.0.2, docs/security/dependencies.md section 10.5): eframe (glow), egui, egui_plot and
            // their normal and build dependencies for x86_64-pc-windows-msvc. None of these may appear in a
            // privileged tree (test `privileged_trees_allow_no_ui_crate`).
            "accesskit",
            "accesskit_consumer",
            "accesskit_windows",
            "accesskit_winit",
            "adler2",
            "ahash",
            "arboard",
            "arrayvec",
            "autocfg",
            "bitflags",
            "bytemuck",
            "bytemuck_derive",
            "byteorder-lite",
            "cfg-if",
            "cfg_aliases",
            "clipboard-win",
            "color",
            "crc32fast",
            "cursor-icon",
            "document-features",
            "dpi",
            "ecolor",
            "eframe",
            "egui",
            "egui-winit",
            "egui_glow",
            "egui_plot",
            "either",
            "emath",
            "epaint",
            "epaint_default_fonts",
            "error-code",
            "euclid",
            "fdeflate",
            "fearless_simd",
            "flate2",
            "foldhash",
            "font-types",
            "gl_generator",
            "glow",
            "glutin",
            "glutin-winit",
            "glutin_egl_sys",
            "glutin_wgl_sys",
            "guillotiere",
            "harfrust",
            "hashbrown",
            "image",
            "itertools",
            "khronos_api",
            "kurbo",
            "libloading",
            "linebender_resource_handle",
            "litrs",
            "lock_api",
            "log",
            "miniz_oxide",
            "moxcms",
            "nohash-hasher",
            "num-traits",
            "once_cell",
            "parking_lot",
            "parking_lot_core",
            "peniko",
            "pin-project-lite",
            "png",
            "polycool",
            "proc-macro2",
            "profiling",
            "pxfm",
            "quote",
            "raw-window-handle",
            "read-fonts",
            "scopeguard",
            "self_cell",
            "simd-adler32",
            "skrifa",
            "smallvec",
            "smol_str",
            "static_assertions",
            "syn",
            "thiserror",
            "thiserror-impl",
            "tracing",
            "tracing-core",
            "unicode-general-category",
            "unicode-ident",
            // Through epaint since egui 0.37 (item 352).
            "unicode-properties",
            "unicode-segmentation",
            "uuid",
            "vello_common",
            "vello_cpu",
            "version_check",
            "web-time",
            "windows",
            "windows-collections",
            "windows-core",
            "windows-future",
            "windows-implement",
            "windows-interface",
            "windows-numerics",
            "windows-result",
            "windows-strings",
            "windows-targets",
            "windows-threading",
            "windows_x86_64_msvc",
            "winit",
            "xml-rs",
            "zerocopy",
        ],
    },
    Policy {
        // M0b native capability probe; runs as the user and, after SG1, as NT SERVICE\Perfy.
        package: "perfy-probe",
        edges: "normal,build",
        allowed: &[
            "perfy-probe",
            "perfy-model",
            "perfy-win",
            "windows-sys",
            "windows-link",
        ],
    },
    Policy {
        package: "perfy-elevated-tests",
        edges: "normal,build,dev",
        allowed: &[
            "perfy-elevated-tests",
            "perfy-model",
            "perfy-win",
            "windows-sys",
            "windows-link",
            "perfy-wire",
            "perfy-ipc",
            "perfy-store",
            "perfy-collect",
            "perfy-replay",
            "perfy-analyze",
            // through perfy-store
            "rusqlite",
            "libsqlite3-sys",
            "bitflags",
            "smallvec",
            "fallible-iterator",
            "fallible-streaming-iterator",
            "cc",
            "find-msvc-tools",
            "shlex",
            "pkg-config",
            "vcpkg",
        ],
    },
];

/// Features that exist for test builds only (enabled through dev-dependencies): a shipped tree that enables one
/// fails the check. `perfy-win/test-dll` loads a first-party fake vendor DLL without verification.
pub const TEST_ONLY_FEATURES: &[&str] = &["test-dll"];

/// The test-only features `cargo tree --format "{p} {f}"` output shows enabled, as `crate/feature`.
pub fn test_only_features(output: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in output.lines() {
        let Some(name) = line.split_whitespace().next() else {
            continue;
        };
        // The features follow the package's version and path, comma-separated (then ` (*)` for a repeat).
        for f in line.split_whitespace().skip(1).flat_map(|t| t.split(',')) {
            let hit = format!("{name}/{f}");
            if TEST_ONLY_FEATURES.contains(&f) && !out.contains(&hit) {
                out.push(hit);
            }
        }
    }
    out
}

/// Extracts the crate names from `cargo tree --prefix none --format {p}` output.
pub fn parse_tree(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// Problems of one `cargo tree` result: the package itself must be listed (an empty or unrelated tree
/// would otherwise pass without checking anything, BC-21), and nothing outside the allow-list may be.
pub fn tree_problems(policy: &Policy, linked: &BTreeSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    if !linked.contains(policy.package) {
        out.push(format!("cargo tree did not list {} itself", policy.package));
    }
    let bad = violations(policy, linked);
    if !bad.is_empty() {
        out.push(format!(
            "links crates outside its allow-list: {}",
            bad.join(", ")
        ));
    }
    out
}

/// Cargo features that compile test support into a crate; only dev-dependencies may enable them.
pub const TEST_FEATURES: &[&str] = &["fault-battery", "failpoints"];

/// The `crate feature` pairs of a `cargo tree --format "{p} [{f}]"` output that enable a test feature.
pub fn test_features(tree: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for line in tree.lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        let Some(list) = line
            .rsplit_once('[')
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(list, _)| list)
        else {
            continue;
        };
        for feature in list.split(',').map(str::trim) {
            if TEST_FEATURES.contains(&feature) {
                found.insert(format!("{name} {feature}"));
            }
        }
    }
    found.into_iter().collect()
}

/// Checks that the shipped tree of every policy's package (normal and build edges, every feature of the package
/// itself) enables no test feature; returns false otherwise.
fn test_features_off() -> bool {
    let mut ok = true;
    let packages: BTreeSet<&str> = POLICIES.iter().map(|p| p.package).collect();
    for package in packages {
        let output = crate::gaterun::output_within(
            Command::new(env!("CARGO")).args([
                "tree",
                "--locked",
                "--package",
                package,
                "--all-features",
                "--edges",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p} [{f}]",
            ]),
            crate::gaterun::TOOL_LIMIT,
        );
        match output {
            Ok(out) if out.status.success() => {
                let found = test_features(&String::from_utf8_lossy(&out.stdout));
                if !found.is_empty() {
                    eprintln!(
                        "graph: {package} enables test features: {}",
                        found.join(", ")
                    );
                    ok = false;
                }
            }
            Ok(out) => {
                eprintln!(
                    "graph: cargo tree failed for {package}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                ok = false;
            }
            Err(err) => {
                eprintln!("graph: cannot run cargo tree: {err}");
                return false;
            }
        }
    }
    if ok {
        println!("graph: no shipped tree enables a test feature");
    }
    ok
}

/// Returns the crates of `linked` that the policy does not allow.
pub fn violations(policy: &Policy, linked: &BTreeSet<String>) -> Vec<String> {
    linked
        .iter()
        .filter(|name| !policy.allowed.contains(&name.as_str()))
        .cloned()
        .collect()
}

/// Checks every policy against `cargo tree`; returns false if any binary links a crate outside its list.
pub fn run() -> bool {
    let mut ok = true;
    for policy in POLICIES {
        let output = crate::gaterun::output_within(
            Command::new(env!("CARGO")).args([
                "tree",
                "--locked",
                "--package",
                policy.package,
                // Every feature, so that a feature-gated dependency (for example `rmsdk`) is checked
                // too; this only resolves the graph, nothing is built.
                "--all-features",
                "--edges",
                policy.edges,
                "--prefix",
                "none",
                "--format",
                "{p} {f}",
            ]),
            crate::gaterun::TOOL_LIMIT,
        );
        let output = match output {
            Ok(out) if out.status.success() => out,
            Ok(out) => {
                eprintln!(
                    "graph: cargo tree failed for {}: {}",
                    policy.package,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                ok = false;
                continue;
            }
            Err(err) => {
                eprintln!("graph: cannot run cargo tree: {err}");
                return false;
            }
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let linked = parse_tree(&text);
        let mut problems = tree_problems(policy, &linked);
        let test_only = test_only_features(&text);
        if !test_only.is_empty() {
            problems.push(format!(
                "enables test-only features: {}",
                test_only.join(", ")
            ));
        }
        if problems.is_empty() {
            println!(
                "graph: {} links {} allowed crates",
                policy.package,
                linked.len()
            );
        } else {
            eprintln!("graph: {}: {}", policy.package, problems.join("; "));
            ok = false;
        }
    }
    test_features_off() && ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_features_are_found_in_a_tree_and_only_there() {
        let tree = concat!(
            "perfy-collector v0.1.0 (X:/repo/crates/perfy-collector) []
",
            "perfy-collect v0.1.0 (X:/repo/crates/perfy-collect) [fault-battery]
",
            "perfy-store v0.1.0 (X:/repo/crates/perfy-store) [default, failpoints] (*)
",
            "rusqlite v0.37.0 [bundled, modern_sqlite]
",
        );
        assert_eq!(
            test_features(tree),
            ["perfy-collect fault-battery", "perfy-store failpoints"]
        );
        assert!(
            test_features(
                "perfy-collect v0.1.0 (X:/repo/crates/perfy-collect) []
"
            )
            .is_empty()
        );
    }

    #[test]
    fn parse_tree_keeps_first_token_and_deduplicates() {
        let out = concat!(
            "perfy-agent v0.1.0 (X:/repo/crates/perfy-agent)\n",
            "perfy-model v0.1.0 (X:/repo/crates/perfy-model)\n",
            "perfy-model v0.1.0 (X:/repo/crates/perfy-model) (*)\n",
        );
        let names: Vec<_> = parse_tree(out).into_iter().collect();
        assert_eq!(names, ["perfy-agent", "perfy-model"]);
    }

    #[test]
    fn violations_lists_crates_outside_the_allow_list() {
        let policy = &POLICIES[1]; // perfy-broker
        let linked: BTreeSet<String> = ["perfy-broker", "perfy-model", "eframe"]
            .map(String::from)
            .into();
        assert_eq!(violations(policy, &linked), ["eframe"]);
    }

    #[test]
    fn an_empty_tree_is_a_problem_not_a_pass() {
        let policy = &POLICIES[0];
        assert_eq!(tree_problems(policy, &BTreeSet::new()).len(), 1);
        let own: BTreeSet<String> = [policy.package.to_owned()].into_iter().collect();
        assert!(tree_problems(policy, &own).is_empty());
    }

    /// cc may reach the broker only as a build dependency (feature `rmsdk`), never as a linked crate.
    #[test]
    fn the_broker_links_no_build_time_crate() {
        let broker: Vec<&Policy> = POLICIES
            .iter()
            .filter(|p| p.package == "perfy-broker")
            .collect();
        let linked = broker.iter().find(|p| p.edges == "normal").expect("normal");
        let built = broker
            .iter()
            .find(|p| p.edges == "normal,build")
            .expect("build");
        for name in ["cc", "find-msvc-tools", "shlex"] {
            assert!(!linked.allowed.contains(&name), "{name}");
            assert!(built.allowed.contains(&name), "{name}");
        }
    }

    /// The collector, broker, agent, probe and elevated-test trees may share with `perfy` only the
    /// first-party crates, windows-sys/windows-link and the two rusqlite dependencies egui also uses: no
    /// UI crate, proc-macro or exempted crate.
    #[test]
    fn privileged_trees_allow_no_ui_crate() {
        const SHARED: &[&str] = &[
            "perfy-model",
            "perfy-win",
            "perfy-wire",
            "perfy-ipc",
            "perfy-analyze",
            "perfy-replay",
            "windows-sys",
            "windows-link",
            // Dependencies of rusqlite in the collector and of egui in perfy: one version each, certified
            // safe-to-deploy for the collector (bitflags: own delta audit M5.0.1; smallvec: imported audits to
            // 1.15.2 and own delta audit to 1.16.0, item 352).
            "bitflags",
            "smallvec",
        ];
        let ui = POLICIES
            .iter()
            .find(|p| p.package == "perfy")
            .expect("perfy policy");
        for policy in POLICIES.iter().filter(|p| p.package != "perfy") {
            for name in policy.allowed {
                assert!(
                    !ui.allowed.contains(name) || SHARED.contains(name),
                    "{} allows the UI crate {name}",
                    policy.package
                );
            }
        }
        for name in [
            "eframe",
            "egui",
            "winit",
            "glutin",
            "syn",
            "bytemuck_derive",
        ] {
            assert!(ui.allowed.contains(&name), "{name}");
        }
    }

    /// The vendor GPU bindings and crates reach the agent only: never the collector, the broker or the probe, and
    /// the elevated test binaries do not link them either (DEC-123 for perfy-gpu-nvidia).
    #[test]
    fn only_the_agent_may_link_the_vendor_gpu_crates() {
        for name in ["amd-adlx", "perfy-gpu-amd", "perfy-gpu-nvidia"] {
            for policy in POLICIES {
                assert_eq!(
                    policy.allowed.contains(&name),
                    policy.package == "perfy-agent",
                    "{name} in {}",
                    policy.package
                );
            }
        }
    }

    #[test]
    fn test_only_features_are_found_in_tree_output() {
        let out = concat!(
            "perfy-agent v0.1.0 (X:/repo/crates/perfy-agent) 
",
            "perfy-win v0.1.0 (X:/repo/crates/perfy-win) test-dll
",
            "windows-sys v0.61.2 Win32_Foundation,Win32_Security
",
            "perfy-win v0.1.0 (X:/repo/crates/perfy-win) other,test-dll (*)
",
        );
        assert_eq!(test_only_features(out), ["perfy-win/test-dll"]);
        let clean = "perfy-win v0.1.0 (X:/repo/crates/perfy-win) 
windows-sys v0.61.2 Win32_Foundation
";
        assert!(test_only_features(clean).is_empty());
    }

    #[test]
    fn every_policy_allows_its_own_package() {
        for policy in POLICIES {
            assert!(
                policy.allowed.contains(&policy.package),
                "{}",
                policy.package
            );
        }
    }
}
