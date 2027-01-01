use super::*;
use crate::scratch::Scratch;

const MIT_WORDS: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy of this software \
                         and associated documentation files (the \"Software\"), to deal in it.";
const APACHE: &str = "Apache License\nVersion 2.0, January 2004\n\nTERMS AND CONDITIONS FOR USE, REPRODUCTION, AND \
                      DISTRIBUTION\n\nEND OF TERMS AND CONDITIONS\n";

/// A fixture of crates on disk, with the `cargo tree` and `cargo metadata` texts that describe them.
struct Crates {
    dir: Scratch,
    packages: Vec<String>,
    tree: String,
}

impl Crates {
    fn new(name: &str) -> Crates {
        Crates {
            dir: Scratch::at("notices", name),
            packages: Vec::new(),
            tree: "0|perfy v0.1.0 (X:\\repo\\crates\\perfy)\n".to_owned(),
        }
    }

    /// A crate that `perfy` links, its licence expression and its licence files.
    fn with(mut self, name: &str, version: &str, licence: &str, files: &[(&str, &str)]) -> Crates {
        let folder = self.dir.join(format!("{name}-{version}"));
        std::fs::create_dir_all(&folder).expect("create");
        for (file, text) in files {
            let path = folder.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
            std::fs::write(path, text).expect("write");
        }
        let manifest = folder.join("Cargo.toml").display().to_string();
        self.packages.push(format!(
            r#"{{"name":"{name}","version":"{version}","source":"registry+https://example.invalid","license":"{licence}","repository":"https://example.invalid/{name}","authors":["Ada <ada@example.invalid>"],"manifest_path":"{}"}}"#,
            manifest.replace('\\', "\\\\")
        ));
        self.tree.push_str(&format!("1|{name} v{version}\n"));
        self
    }

    fn works(&self) -> Result<Vec<Work>, String> {
        let metadata = format!(r#"{{"packages":[{}]}}"#, self.packages.join(","));
        let standard = BTreeMap::from([(
            "MIT".to_owned(),
            format!("MIT License\n\nCopyright (c) <year> <copyright holders>\n\n{MIT_WORDS}"),
        )]);
        crate_works(&Tree::read(&self.tree)?, &described(&metadata)?, &standard)
    }

    fn page(&self) -> String {
        render(
            "INTRODUCTION",
            &[("Rust libraries", self.works().expect("works"))],
        )
        .expect("page")
    }
}

fn mit(holder: &str) -> String {
    format!("MIT License\n\nCopyright (c) {holder}\n\n{MIT_WORDS}\n")
}

#[test]
fn two_crates_with_the_same_words_share_one_text_and_keep_their_own_copyright_lines() {
    let page = Crates::new("shared")
        .with("one", "1.0.0", "MIT", &[("LICENSE", &mit("2020 One"))])
        // The same words with other line ends and another width.
        .with(
            "two",
            "2.0.0",
            "MIT",
            &[(
                "LICENSE-MIT",
                &mit("2021 Two").replace("to any", "to\r\nany"),
            )],
        )
        .page();
    assert_eq!(
        page.matches("Permission is hereby granted").count(),
        1,
        "{page}"
    );
    assert!(
        page.contains(
            "one 1.0.0\n  Copyright (c) 2020 One\n\ntwo 2.0.0\n  Copyright (c) 2021 Two\n"
        ),
        "{page}"
    );
}

#[test]
fn a_text_with_other_words_is_printed_on_its_own() {
    let page = Crates::new("wordings")
        .with("one", "1.0.0", "MIT", &[("LICENSE", &mit("2020 One"))])
        .with(
            "two",
            "2.0.0",
            "MIT",
            &[(
                "LICENSE",
                &mit("2021 Two").replace("to deal in it", "to deal with it"),
            )],
        )
        .page();
    assert!(page.contains("MIT License (wording 1 of 2)"), "{page}");
    assert!(
        page.contains("to deal in it") && page.contains("to deal with it"),
        "{page}"
    );
}

#[test]
fn a_crate_without_a_licence_file_gets_the_standard_text_and_its_authors_without_their_address() {
    let page = Crates::new("no-file")
        .with("bare", "1.0.0", "MIT", &[])
        .page();
    assert!(
        page.contains(
            "Its package holds no licence file; this is the standard text. Author: Ada\n"
        ),
        "{page}"
    );
    assert!(page.contains(MIT_WORDS), "{page}");
    assert!(!page.contains('@') && !page.contains("<year>"), "{page}");
}

#[test]
fn a_choice_of_licences_names_the_one_used_and_prints_only_its_text() {
    let page = Crates::new("choice")
        .with(
            "both",
            "1.0.0",
            "MIT OR Apache-2.0",
            &[
                ("LICENSE-APACHE", APACHE),
                ("LICENSE-MIT", &mit("2020 Both")),
            ],
        )
        .page();
    assert!(
        page.contains("  Licence: MIT OR Apache-2.0 (used here: MIT)\n"),
        "{page}"
    );
    assert!(!page.contains("END OF TERMS AND CONDITIONS"), "{page}");
}

#[test]
fn code_of_someone_else_inside_a_crate_is_named_with_its_folder() {
    let page = Crates::new("inner")
        .with(
            "outer",
            "1.0.0",
            "MIT",
            &[
                ("LICENSE", &mit("2020 Outer")),
                ("src/spin/LICENSE", &mit("2014 Inner")),
            ],
        )
        .page();
    assert!(
        page.contains("outer 1.0.0, folder src/spin\n  Copyright (c) 2014 Inner\n"),
        "{page}"
    );
}

#[test]
fn a_notice_file_is_printed_whole() {
    let page = Crates::new("notice")
        .with(
            "noted",
            "1.0.0",
            "Apache-2.0",
            &[("LICENSE", APACHE), ("NOTICE", "Made by Noted.\n")],
        )
        .page();
    assert!(
        page.contains("NOTICE of noted 1.0.0") && page.contains("Made by Noted."),
        "{page}"
    );
}

/// The comparison of the gate: the same crates with one version changed do not match the committed file.
#[test]
fn a_changed_version_makes_the_comparison_fail_and_names_the_command() {
    let page = |version: &str| {
        Crates::new(&format!("version-{version}"))
            .with("one", version, "MIT", &[("LICENSE", &mit("2020 One"))])
            .page()
    };
    let committed = page("1.0.0");
    assert_eq!(difference(&committed, &page("1.0.0")), None);
    let problem = difference(&committed, &page("1.0.1")).expect("a difference");
    assert!(problem.contains(COMMAND), "{problem}");
    assert!(
        problem.contains("one 1.0.0") && problem.contains("one 1.0.1"),
        "{problem}"
    );
}

#[test]
fn a_file_with_other_line_ends_does_not_match() {
    assert!(difference("a\r\nb\r\n", "a\nb\n").is_some());
}

/// What a procedural macro leads to is in no program; a crate that is linked as well stays a linked one.
#[test]
fn a_crate_behind_a_procedural_macro_is_said_to_write_code_only() {
    let tree = Tree::read(
        "0|perfy v0.1.0 (X:\\a)\n1|derive v1.0.0 (proc-macro)\n2|syn v2.0.0\n1|linked v1.0.0\n0|perfy-broker v0.1.0 \
         (X:\\b)\n1|linked v1.0.0 (*)\n2|deep v1.0.0\n",
    )
    .expect("tree");
    let held = tree.holders();
    let of = |name: &str| {
        held.iter()
            .find(|((n, _), _)| n == name)
            .map(|(_, h)| h.as_str())
            .unwrap_or_default()
    };
    assert!(
        of("syn").starts_with("perfy.exe (it writes parts"),
        "{}",
        of("syn")
    );
    assert_eq!(of("linked"), EVERY_PROGRAM);
    // `(*)`: the dependencies printed at one place count for the others.
    assert_eq!(of("deep"), EVERY_PROGRAM);
    assert_eq!(of("perfy-broker"), "perfy-broker.exe, perfy_setup.dll");
}

#[test]
fn a_tree_line_that_cannot_be_read_is_refused() {
    for bad in [
        "perfy v0.1.0",
        "x|perfy v0.1.0",
        "0|perfy",
        "2|perfy v0.1.0",
    ] {
        assert!(Tree::read(bad).is_err(), "{bad}");
    }
}

const LIBRARY: &str = r#"<h2 id="in-tree-files">In-tree files</h2>
<p>
<b>File/Directory:</b> <code>.</code>
</p>
<p><b>License:</b> Apache-2.0 OR MIT</p>
<p><b>Copyright:</b> The Rust Project Developers (see https://thanks.rust-lang.org)</p>
<p><b>File/Directory:</b> <code>library/std/src/sync/mpmc</code></p>
<p><b>License:</b> Apache-2.0 OR MIT</p>
<p><b>Copyright:</b> 2019 The Crossbeam Project Developers</p>
<h2 id="out-of-tree-dependencies">Out-of-tree dependencies</h2>
<h3>x map-1.0.0</h3>
<p><b>URL:</b> <a href="https://crates.io/crates/map/1.0.0">https://crates.io/crates/map/1.0.0</a></p>
<p><b>Authors:</b> Ada &#60;ada@example.invalid&#62;, Bo</p>
<p><b>License:</b> MIT</p>
<summary><code>LICENSE</code></summary>
<pre>
Copyright (c) 2016 Map
Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the &#34;Software&#34;), to deal in it.
</pre>
<h3>x map-2.0.0</h3>
<p><b>URL:</b> <a href="https://crates.io/crates/map/2.0.0">https://crates.io/crates/map/2.0.0</a></p>
<p><b>Authors:</b> </p>
<p><b>License:</b> MIT</p>
"#;

#[test]
fn the_rust_librarys_notices_are_read() {
    let (parts, crates) = library_notices(LIBRARY).expect("read");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1].path, "library/std/src/sync/mpmc");
    assert_eq!(
        parts[1].holders,
        ["Copyright 2019 The Crossbeam Project Developers"]
    );
    assert_eq!(
        (crates[0].name.as_str(), crates[0].version.as_str()),
        ("map", "1.0.0")
    );
    assert_eq!(crates[0].authors, ["Ada", "Bo"]);
    assert!(
        crates[0].files[0].1.contains("(the \"Software\")"),
        "{:?}",
        crates[0].files
    );
}

/// Of the versions the notices list, only the one the compiled library names is in the programs.
#[test]
fn the_compiled_library_tells_which_version_is_inside() {
    let dir = Scratch::at("notices", "rlib");
    std::fs::create_dir_all(&*dir).expect("create");
    let file = dir.join("libmap-00.rlib");
    std::fs::write(&file, b"\x00/rust/deps/map-1.0.0/src/lib.rs\x00map-core").expect("write");
    let standard = BTreeMap::from([("MIT".to_owned(), mit("<year>"))]);
    let works =
        library_works("1.0", LIBRARY, &[("map".to_owned(), file)], &standard).expect("works");
    let names: Vec<String> = works.iter().map(Work::label).collect();
    assert_eq!(
        names,
        [
            "Rust standard library 1.0",
            "Rust standard library 1.0, library/std/src/sync/mpmc",
            "map 1.0.0"
        ]
    );
    let unknown = library_works(
        "1.0",
        LIBRARY,
        &[("new".to_owned(), dir.join("x"))],
        &standard,
    );
    assert!(unknown.expect_err("refused").contains("new"));
}

/// The releases the list names are those the fonts were made from.
#[test]
fn the_fonts_are_listed_with_the_releases_of_their_record() {
    let record =
        std::fs::read_to_string(crate::repo_root().join("assets/fonts/README.md")).expect("record");
    assert!(record.contains(&format!("Inter {INTER} `LICENSE.txt`")));
    assert!(record.contains(&format!("lucide-static {LUCIDE} `LICENSE`")));
}

#[test]
fn html_text_is_resolved() {
    assert_eq!(
        plain("<b>a &lt;b&gt; &#34;c&#x27; &amp; &nope; d</b>"),
        "a <b> \"c' & &nope; d"
    );
}

/// A file added to the installer is Perfy's own, a licence text, or a work the committed notices name.
#[test]
fn every_file_the_package_installs_is_perfys_own_or_is_named() {
    let repo = crate::repo_root();
    let installer = std::fs::read_to_string(repo.join("installer/perfy.wxs")).expect("installer");
    let notices = std::fs::read_to_string(repo.join(FILE)).expect("notices");
    let installed: Vec<&str> = installer
        .lines()
        .filter(|l| l.trim_start().starts_with("<File "))
        .filter_map(|l| l.split_once(" Name=\"")?.1.split('"').next())
        .collect();
    assert!(installed.len() >= 10, "{installed:?}");
    for name in installed {
        let own = crate::msi::PAYLOAD.contains(&name.trim_end_matches(".exe"));
        let text = [FILE, "PresentMon-LICENSE.txt", "COPYING"].contains(&name);
        let list = notices.split("PART 2:").next().unwrap_or_default();
        assert!(own || text || list.contains(name), "{name} is in no notice");
    }
}
