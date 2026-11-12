//! SG4-F15: the collector creates no process except the PresentMon child, through
//! `perfy_win::helper::spawn_with_output`, whose handle list keeps the child's pipe ends out of every other process.
//! Those write ends are inheritable from `CreatePipe` until `CreateProcessW` returns; a `std::process::Command` or
//! another `CreateProcessW` on another collector thread meanwhile would inherit them, and `stop_child` would then
//! wait without end in the reader join.
//!
//! The scan reads the production text of every first-party crate the collector links (from the crates'
//! `Cargo.toml` files): comments, `_tests.rs` files and `#[cfg(test)]` items are left out, each item up to its own
//! end (BC-2402, N3-SG5R-07), and whitespace is collapsed, so a call split over lines is seen whole (N3-SG5R-08).
//! String literals stay in the text: a name in a string is a false positive, which fails loudly. `perfy-broker`'s
//! `broker::tests` does the same for the broker (SG3B-F09).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The crates linked into `perfy-collector.exe` that may call process creation; `perfy-win` defines it
/// (helper.rs) and is checked apart. [`linked_crates`] must find exactly these and `perfy-win`.
const CRATES: [&str; 8] = [
    "perfy-collector",
    "perfy-collect",
    "perfy-store",
    "perfy-ipc",
    "perfy-analyze",
    "perfy-model",
    "perfy-wire",
    "perfy-replay",
];

/// The scanner, shared with the broker's, the agent's and the window's scans through `#[path]` (N4-PRIV-01,
/// N4-PRIV-02, BC-2610): the production text (comments and test items left out, whitespace collapsed), the
/// creation and inheritance rules and a binary's module tree.
#[path = "support/process_scan.rs"]
mod process_scan;

use process_scan::{
    crates_root, creation_kinds, creations, helper_paths, helper_spawns, inheritance,
    linked_crates, module_files, production, read, rel, sources,
};

/// The scanner finds creations in production code and ignores comments and test items.
#[test]
fn the_scanner_sees_production_code_only() {
    let src = "fn a() {\n    let c = std::process::Command::new(x);\n}\n// CreateProcessW in a comment\n\
               /* WinExec in a block /* nested */ comment */\n\
               #[cfg(test)]\nmod tests {\n    fn t() { std::process::Command::new(y); }\n}\n\
               #[cfg(test)]\n#[path = \"t.rs\"]\nmod t;\nfn b() { ShellExecuteW(); }\n";
    assert_eq!(
        creations(&production(src), &[]),
        [
            "process::Command::new(x)",
            "Command::new(x)",
            "ShellExecuteW()"
        ]
    );
}

/// N3-SG5R-07: a `#[cfg(test)]` item is left out up to its own end, so the production code after it is scanned:
/// after a one-line braced item, an item closed by `];` or `};`, a multi-line attribute before `mod t;`, a block
/// whose strings, characters and comments hold braces, a function whose generics hold a `,`, and an indented item.
#[test]
fn a_test_item_is_left_out_up_to_its_own_end() {
    let forms = [
        "#[cfg(test)]\nfn t() {}\n",
        "#[cfg(test)]\nimpl A for B {}\n",
        "#[cfg(test)]\nconst T: [&str; 2] = [\n    \"a\",\n    \"b\",\n];\n",
        "#[cfg(test)]\nstatic S: S = S {\n    a: 1,\n};\n",
        "#[cfg(test)]\n#[allow(\n    clippy::unwrap_used,\n    clippy::indexing_slicing\n)]\nmod t;\n",
        "#[cfg(test)]\nmod tests {\n    const A: &str = \"}\";\n    const B: &str = r#\"}\"#;\n    // }\n    \
         fn t() {\n        let c = '{';\n        Command::new(test);\n    }\n}\n",
        "#[cfg(test)]\npub(crate) fn t(a: u8) -> Result<Rows, String> {\n    Command::new(test)\n}\n",
        "impl A {\n    #[cfg(test)]\n    fn t() {}\n}\n",
    ];
    for form in forms {
        let src = format!("{form}fn p() {{\n    let c = Command::new(after);\n}}\n");
        assert_eq!(
            creations(&production(&src), &[]),
            ["Command::new(after)"],
            "{form}"
        );
    }
}

/// A `#[cfg(test)]` match arm or field ends at its `,`: the arms and fields after it are scanned.
#[test]
fn a_test_match_arm_or_field_ends_at_its_comma() {
    let src = "fn m(x: u8) {\n    match x {\n        #[cfg(test)]\n        0 => t(Command::new(test)),\n        \
               _ => run(Command::new(arm)),\n    }\n}\nstruct S {\n    #[cfg(test)]\n    pub probe: bool,\n    \
               a: u8,\n}\n";
    let text = production(src);
    assert_eq!(
        text,
        "fn m(x:u8){match x{_=>run(Command::new(arm)),}}struct S{a:u8,}"
    );
    assert_eq!(creations(&text, &[]).len(), 1, "{text}");
}

/// N3-SG5R-08: a renamed std `Command`, a `Command::new` split over lines, and a `perfy_win::helper` spawn function
/// named in a call or an import are found.
#[test]
fn renamed_split_and_helper_spawns_are_found() {
    let found = |src: &str| creations(&production(src), &[]);
    assert_eq!(
        found("use std::process::{Child, Command as Cmd};\nfn p() { Cmd::new(x); }\n"),
        ["process::{Child,Command as Cmd}"]
    );
    assert_eq!(
        found("use std::process::Command as Cmd;\n"),
        ["process::Command as Cmd"]
    );
    assert_eq!(
        found("fn p() {\n    let c = Command\n        ::new(x);\n}\n"),
        ["Command::new(x)"]
    );
    assert_eq!(
        found(
            "use perfy_win::helper as h;\nuse perfy_win::helper::{self as g};\nuse perfy_win::helper::*;\n"
        ),
        ["helper as h", "helper::{self as g}", "helper::*"]
    );
    let spawns = |src: &str| helper_spawns(&production(src));
    assert_eq!(
        spawns("fn p() { perfy_win::helper::spawn_in(&exe, &args); }\n"),
        ["spawn_in"]
    );
    assert_eq!(
        spawns("use perfy_win::helper::{\n    Job,\n    spawn,\n};\nfn p() { spawn(&exe); }\n"),
        ["spawn"]
    );
    assert_eq!(
        spawns(
            "use perfy_win::helper::spawn_piped;\nfn p() { helper\n    ::spawn_with_output(x); }\n"
        ),
        ["spawn_piped", "spawn_with_output"]
    );
    // BC-2610: the window's start of a program is a process creation too.
    assert_eq!(
        spawns("fn p() { perfy_win::helper::start_program(&exe, \"\", None); }\n"),
        ["start_program"]
    );
    assert_eq!(
        spawns("fn p() { child::spawn(x); pawnio_helper::spawn(y); }\n"),
        Vec::<String>::new()
    );
}

/// N4-PRIV-01: the forms that the broker's per-line scan missed are found here, each under its rule: std's
/// `Command` imported in a list without a new name (perfy-agent's `supervisor.rs` form), the helper module renamed
/// in a list, and a spawn function imported in a list or under another name.
#[test]
fn listed_and_renamed_imports_are_found_under_their_rule() {
    let kinds = |src: &str| creation_kinds(&production(src), &[]);
    let listed = "use std::process::{Child, Command};\nfn p() -> Child {\n    Command::new(exe).spawn()\n}\n";
    assert_eq!(kinds(listed), ["Command::new(", "process::{"]);
    assert_eq!(
        creations(&production(listed), &[]),
        ["Command::new(exe).spawn()}", "process::{Child,Command}"]
    );
    assert_eq!(
        kinds("use std::process::{Command as Cmd, Stdio};\nfn p() { Cmd::new(x); }\n"),
        ["process::{"]
    );
    assert_eq!(
        kinds("use perfy_win::{helper as h, token};\nfn p() { h::spawn_in(&exe); }\n"),
        ["helper as"]
    );
    assert_eq!(
        kinds(
            "use perfy_win::helper as h;\nuse perfy_win::helper::{self as g};\nuse perfy_win::helper::*;\n"
        ),
        ["helper as", "helper::{", "helper::*"]
    );
    let spawns = |src: &str| helper_spawns(&production(src));
    assert_eq!(
        spawns("use perfy_win::helper::{Job, spawn_piped};\nfn p() { spawn_piped(&exe); }\n"),
        ["spawn_piped"]
    );
    assert_eq!(
        spawns(
            "use perfy_win::helper::start_program as start;\nfn p() { start(exe, \"\", None); }\n"
        ),
        ["start_program"]
    );
    assert_eq!(
        kinds("use perfy_wire::broker::{Body, Command};\nfn p() { Command::Resume.encode(); }\n"),
        Vec::<&str>::new(),
        "another type named Command"
    );
}

/// N4-PRIV-01: a binary's module tree follows its `mod` declarations from the root file: a file module, a folder
/// with `mod.rs`, the children of a file module in its own folder, a `#[path]`, an inline module; a test module
/// and a `mod` in a string are no part of it.
#[test]
fn a_module_tree_follows_the_mod_declarations() {
    let dir = perfy_testkit::TestDir::new("module-tree");
    let write = |root: &Path, name: &str, text: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        std::fs::write(&path, text).expect("file");
    };
    let main = "mod a;\npub(crate) mod b;\n#[path = \"other/c.rs\"]\nmod c;\nmod inline {\n    mod d;\n}\n\
                #[cfg(test)]\nmod e;\nconst S: &str = \"mod f;\";\n";
    for (name, text) in [
        ("main.rs", main),
        ("a.rs", "mod g;\n"),
        ("a/g.rs", ""),
        ("b/mod.rs", "pub mod h;\n"),
        ("b/h.rs", ""),
        ("other/c.rs", "mod i;\n"),
        ("other/c/i.rs", ""),
        ("inline/d.rs", ""),
        ("e.rs", "not part of the tree"),
        ("f.rs", "not part of the tree"),
    ] {
        write(dir.path(), name, text);
    }
    let mut names: Vec<String> = module_files(&dir.join("main.rs"))
        .iter()
        .map(|f| rel(dir.path(), f))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "a.rs",
            "a/g.rs",
            "b/h.rs",
            "b/mod.rs",
            "inline/d.rs",
            "main.rs",
            "other/c.rs",
            "other/c/i.rs"
        ]
    );
}

/// N4-PRIV-02: the names that make a handle inheritable are found wherever they stand, through a renamed Win32
/// import too, and every path through `perfy_win::helper` is listed, for the binaries that name none.
#[test]
fn inheritable_handles_and_helper_paths_are_found() {
    let text = production(
        "use windows_sys::Win32::Foundation::SetHandleInformation as set_info;\n\
         fn f() {\n    let sa = SECURITY_ATTRIBUTES { bInheritHandle: 1, ..sa };\n}\n\
         // DuplicateHandle in a comment\n",
    );
    assert_eq!(
        inheritance(&text),
        ["bInheritHandle", "SetHandleInformation"]
    );
    let paths = production(
        "use perfy_win::{helper::Job, token};\nfn p() { pawnio_helper::spawn(x); perfy_win::helper::quote(a); }\n",
    );
    assert_eq!(
        helper_paths(&paths),
        ["helper::Job,token}", "helper::quote(a)"]
    );
}

/// N3-SG5R-09: the scanned crates are the ones the collector links, read from the manifests.
#[test]
fn the_scanned_crates_are_the_ones_the_collector_links() {
    let mut expected: BTreeSet<String> = CRATES.iter().map(|c| (*c).to_owned()).collect();
    expected.insert("perfy-win".to_owned());
    assert_eq!(linked_crates(&crates_root(), "perfy-collector"), expected);
}

#[test]
fn the_collector_creates_no_process_but_the_presentmon_child() {
    let root = crates_root();
    let mut spawns: Vec<(PathBuf, String)> = Vec::new();
    for name in CRATES {
        let mut files = Vec::new();
        sources(&root.join(name).join("src"), &mut files);
        assert!(!files.is_empty(), "{name} has no sources");
        for path in files {
            let text = production(&read(&path));
            assert_eq!(
                creations(&text, &[]),
                Vec::<String>::new(),
                "{}: a process creation in production code",
                path.display()
            );
            spawns.extend(helper_spawns(&text).into_iter().map(|n| (path.clone(), n)));
        }
    }
    let child = root
        .join("perfy-collect")
        .join("src")
        .join("frametiming")
        .join("child.rs");
    assert_eq!(
        spawns,
        [(child, "spawn_with_output".to_owned())],
        "one PresentMon spawn site"
    );
}

/// `perfy-win` creates processes only in `helper.rs`, the spawn functions whose handle lists this rule relies on,
/// with one `CreateProcessW` call (`spawn_inner`) and one `ShellExecuteExW` (`start_elevated`, 211c: Windows'
/// elevation service starts the program, which inherits nothing); the full list of names applies everywhere else
/// (N3-SG5R-10).
#[test]
fn perfy_win_creates_processes_only_in_its_helper_module() {
    let mut files = Vec::new();
    sources(&crates_root().join("perfy-win").join("src"), &mut files);
    let mut helper_seen = false;
    for path in files {
        let text = production(&read(&path));
        let helper = path.file_name().is_some_and(|n| n == "helper.rs");
        let allowed: &[&str] = if helper {
            &["CreateProcessW", "ShellExecuteExW"]
        } else {
            &[]
        };
        assert_eq!(
            creations(&text, allowed),
            Vec::<String>::new(),
            "{}: a process creation outside helper.rs's CreateProcessW",
            path.display()
        );
        assert_eq!(
            helper_spawns(&text),
            Vec::<String>::new(),
            "{}: a helper spawn inside perfy-win",
            path.display()
        );
        if helper {
            helper_seen = true;
            assert_eq!(
                text.matches("CreateProcessW(").count(),
                1,
                "one CreateProcessW call in helper.rs"
            );
        }
    }
    assert!(helper_seen, "helper.rs is scanned");
}
