//! `cargo xtask licence --notices` (item 713): writes [`FILE`], the copyright notices and licence texts of every
//! third-party work in the installer package. The licence step of the gate builds the same text and refuses a
//! committed file that differs from it, so a dependency change cannot ship with the notices of the previous one.
//!
//! What it reads, all of it on this PC: `cargo tree` (which crate each program links), `cargo metadata` (where each
//! crate's source is, its licence and its authors), the licence files in those sources, the pinned Rust toolchain's
//! `COPYRIGHT-library.html`, its licence texts and the names of its compiled libraries (the standard library and the
//! crates inside it), the fonts' licence files, and the pins of PresentMon and of the PawnIO modules. The text holds
//! no date and no path of this PC. [`crate::noticetext`] reads the licence texts and lays the page out.

use crate::json::{self, Value};
use crate::noticetext::{Files, Part, Work, clean, label, licences_in, parts_of, render, split};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The committed file, which the package installs and About shows.
pub const FILE: &str = "THIRD-PARTY-NOTICES.txt";

/// The command that writes [`FILE`].
pub const COMMAND: &str = "cargo xtask licence --notices";

const INTRODUCTION: &str = "THIRD-PARTY NOTICES

Perfy contains works made by other people. This file names each of them and reproduces its copyright notice and its
licence text, as those licences ask.

Perfy itself is free software under the GNU General Public License, version 3 or later. To read that licence, open
Perfy, go to About and click Licence; it is also the file LICENSE of Perfy's source code.

Part 1 lists the works. For each one it gives the licence its publisher chose, the address of its source, and the files
of Perfy's installer package that hold it. \"Every Perfy program\" means perfy.exe (the window), perfy-agent.exe,
perfy-collector.exe, perfy-broker.exe and perfy_setup.dll (which runs only while Windows installs, changes or removes
Perfy). Where a publisher offers a choice of licences, the one Perfy uses is named after it.

Part 2 holds the copyright notices and the licence texts.";

const EVERY_PROGRAM: &str = "every Perfy program";

/// The libraries of the toolchain that are part of the Rust standard library's own source, and so covered by its
/// in-tree notices.
const IN_TREE: [&str; 15] = [
    "alloc",
    "compiler_builtins",
    "core",
    "panic_abort",
    "panic_unwind",
    "proc_macro",
    "profiler_builtins",
    "rustc_std_workspace_alloc",
    "rustc_std_workspace_core",
    "rustc_std_workspace_std",
    "std",
    "std_detect",
    "sysroot",
    "test",
    "unwind",
];

/// The libraries of the toolchain that no program links: `getopts` belongs to the test harness (`test`) and
/// `rustc_literal_escaper` to the compiler's side of procedural macros (`proc_macro`).
const NEVER_LINKED: [&str; 2] = ["getopts", "rustc_literal_escaper"];

/// The parts of the standard library's source that Windows programs do not hold.
const NOT_ON_WINDOWS: [&str; 1] = ["library/std/src/sys/sync/mutex/fuchsia.rs"];

/// A font inside the crate `epaint_default_fonts` (folder `fonts`).
struct CrateFont {
    name: &'static str,
    version: &'static str,
    /// The font files; the first one's own name table holds `holder`.
    files: &'static [&'static str],
    licence: &'static str,
    source: &'static str,
    /// The licence file of `fonts`.
    text: &'static str,
    /// The copyright line of the font's name table, when its licence file has none.
    holder: Option<&'static str>,
}

/// egui's default fonts. Every `.ttf` of the crate's folder must be here, so a new font in an egui update stops the
/// build of the notices until its licence is read.
const CRATE_FONTS: [CrateFont; 4] = [
    CrateFont {
        name: "Hack (font)",
        version: "3.003",
        files: &["Hack-Regular.ttf"],
        licence: "MIT AND Bitstream-Vera",
        source: "https://github.com/source-foundry/Hack",
        text: "Hack-Regular.txt",
        holder: None,
    },
    CrateFont {
        name: "Ubuntu Light (font)",
        version: "0.83",
        files: &["Ubuntu-Light.ttf"],
        licence: "Ubuntu-font-1.0",
        source: "https://design.ubuntu.com/font",
        text: "UFL.txt",
        holder: Some("Copyright 2011 Canonical Ltd.  Licensed under the Ubuntu Font Licence 1.0"),
    },
    CrateFont {
        name: "Noto Emoji (font)",
        version: "1.05",
        files: &["NotoEmoji-Regular.ttf"],
        licence: "OFL-1.1",
        source: "https://github.com/googlefonts/noto-emoji",
        text: "OFL.txt",
        holder: Some("Copyright 2013 Google Inc. All Rights Reserved."),
    },
    CrateFont {
        name: "emoji-icon-font (font)",
        version: "1.1",
        files: &["emoji-icon-font.ttf", "egui-icons.ttf"],
        licence: "MIT",
        source: "https://github.com/jslegers/emoji-icon-font",
        text: "emoji-icon-font-mit-license.txt",
        holder: None,
    },
];

const FONT_CRATE: &str = "epaint_default_fonts";
/// The licence of the code of [`FONT_CRATE`], and what its fonts add to the crate's expression.
const FONT_CRATE_CODE: &str = "MIT OR Apache-2.0";
const FONT_CRATE_FONTS: &str = " AND OFL-1.1 AND Ubuntu-font-1.0";

/// The releases of the two fonts committed under `assets/fonts` (assets/fonts/README.md).
pub const INTER: &str = "4.1";
pub const LUCIDE: &str = "1.61.0";

/// The crates of the shipped programs, from `cargo tree --prefix depth --format "|{p}"` with one root per program.
#[derive(Debug, Default)]
struct Tree {
    roots: Vec<Package>,
    under: BTreeMap<Package, BTreeSet<Package>>,
    macros: BTreeSet<Package>,
}

/// A crate's name and version.
type Package = (String, String);

impl Tree {
    /// Reads the tree. A package printed again without its dependencies (`(*)`) keeps those of its first place.
    fn read(text: &str) -> Result<Tree, String> {
        let mut out = Tree::default();
        let mut above: Vec<Package> = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let bad = || format!("cargo tree printed a line that cannot be read: {line:?}");
            let (depth, rest) = line.split_once('|').ok_or_else(bad)?;
            let depth: usize = depth.parse().map_err(|_| bad())?;
            let mut words = rest.split_whitespace();
            let name = words.next().ok_or_else(bad)?;
            let version = words
                .next()
                .and_then(|v| v.strip_prefix('v'))
                .ok_or_else(bad)?;
            let package = (name.to_owned(), version.to_owned());
            if words.any(|w| w == "(proc-macro)") {
                out.macros.insert(package.clone());
            }
            if depth > above.len() {
                return Err(bad());
            }
            above.truncate(depth);
            match above.last() {
                Some(parent) => {
                    out.under
                        .entry(parent.clone())
                        .or_default()
                        .insert(package.clone());
                }
                None => out.roots.push(package.clone()),
            }
            above.push(package);
        }
        Ok(out)
    }

    /// Everything `root` depends on; without what only a procedural macro leads to when `linked`.
    fn reach(&self, root: &Package, linked: bool) -> BTreeSet<Package> {
        let mut seen = BTreeSet::new();
        let mut next = vec![root.clone()];
        while let Some(p) = next.pop() {
            if (linked && self.macros.contains(&p)) || !seen.insert(p.clone()) {
                continue;
            }
            next.extend(self.under.get(&p).into_iter().flatten().cloned());
        }
        seen
    }

    /// For every crate, the files of the package that hold it, as the list says it.
    fn holders(&self) -> BTreeMap<Package, String> {
        let mut linked: BTreeMap<Package, BTreeSet<&str>> = BTreeMap::new();
        let mut written: BTreeMap<Package, BTreeSet<&str>> = BTreeMap::new();
        for root in &self.roots {
            for p in self.reach(root, true) {
                linked.entry(p).or_default().insert(&root.0);
            }
            for p in self.reach(root, false) {
                written.entry(p).or_default().insert(&root.0);
            }
        }
        written
            .into_iter()
            .map(|(p, by)| {
                let held = match linked.get(&p) {
                    Some(roots) if roots.len() == self.roots.len() => EVERY_PROGRAM.to_owned(),
                    Some(roots) => files_of(roots),
                    None => format!(
                        "{} (it writes parts of the program while Perfy is built)",
                        files_of(&by)
                    ),
                };
                (p, held)
            })
            .collect()
    }
}

/// The files that the programs `packages` put into the installer package.
fn files_of(packages: &BTreeSet<&str>) -> String {
    let mut out = Vec::new();
    for stem in crate::msi::PAYLOAD
        .iter()
        .filter(|stem| packages.contains(*stem))
    {
        out.push(format!("{stem}.exe"));
        // The custom-action DLL is the library of the broker's package.
        if *stem == "perfy-broker" {
            out.push(crate::msi::SETUP_DLL.to_owned());
        }
    }
    out.join(", ")
}

/// What `cargo metadata` says of a crate.
#[derive(Debug)]
struct Described {
    folder: PathBuf,
    licence: String,
    source: String,
    authors: Vec<String>,
}

/// The third-party packages of `cargo metadata` (those with a source).
fn described(metadata: &str) -> Result<BTreeMap<Package, Described>, String> {
    let root = json::parse(metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let text = |p: &Value, key: &str| p.get(key).and_then(Value::str).unwrap_or("").to_owned();
    let mut out = BTreeMap::new();
    for p in root.get("packages").map(Value::items).unwrap_or_default() {
        let registry = text(p, "source");
        if registry.is_empty() {
            continue;
        }
        let (name, version) = (text(p, "name"), text(p, "version"));
        let folder = Path::new(&text(p, "manifest_path"))
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut source = text(p, "repository");
        if source.is_empty() {
            source = format!("https://crates.io/crates/{name}/{version}");
        }
        if let Some(commit) = registry
            .strip_prefix("git+")
            .and_then(|s| s.split_once('#'))
            .map(|(_, commit)| commit)
        {
            source = format!("{source}, commit {commit}");
        }
        let about = Described {
            folder,
            licence: text(p, "license"),
            source,
            authors: p
                .get("authors")
                .map(Value::items)
                .unwrap_or_default()
                .iter()
                .filter_map(|a| a.str())
                .map(without_address)
                .collect(),
        };
        if out.insert((name.clone(), version.clone()), about).is_some() {
            return Err(format!(
                "cargo metadata lists {name} {version} from two sources"
            ));
        }
    }
    Ok(out)
}

/// An author's name without the e-mail address after it.
fn without_address(author: &str) -> String {
    author
        .split_once('<')
        .map_or(author, |(name, _)| name)
        .trim()
        .to_owned()
}

/// Whether a file of a crate is a licence file, by its name.
fn is_licence_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !name.ends_with(".rs")
        && ["licen", "unlicense", "copying"]
            .iter()
            .any(|p| name.starts_with(p))
}

/// The licence files of the crate in `folder` and its `NOTICE` files, as paths under it with forward slashes, in the
/// order of their names. Tests, benches and examples are not part of a program.
fn licence_files(folder: &Path) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut next = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, under)) = next.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry
                .file_type()
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
            if kind.is_dir() {
                if !["tests", "benches", "examples", ".git"].contains(&name.as_str()) {
                    next.push((entry.path(), format!("{under}{name}/")));
                }
            } else if is_licence_name(&name) || name.to_ascii_lowercase().starts_with("notice") {
                out.push((format!("{under}{name}"), read_text(&entry.path())?));
            }
        }
    }
    out.sort();
    Ok(out)
}

fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// A licence text printed whole for one work: it holds more than one licence, or words of its own.
fn whole(work: &str, title: &str, text: &str) -> Part {
    let body = clean(text);
    Part {
        id: format!("whole {work}"),
        title: title.to_owned(),
        work: work.to_owned(),
        holders: body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("Copyright (c) "))
            .map(str::to_owned)
            .collect(),
        body,
    }
}

/// The crates of the shipped programs with their notices.
fn crate_works(
    tree: &Tree,
    about: &BTreeMap<Package, Described>,
    standard: &BTreeMap<String, String>,
) -> Result<Vec<Work>, String> {
    let held: Vec<(&Package, &Described, String)> = tree
        .holders()
        .into_iter()
        .filter_map(|(p, held)| about.get_key_value(&p).map(|(p, d)| (p, d, held)))
        .collect();
    let mut files: BTreeMap<&Package, Vec<(String, String)>> = BTreeMap::new();
    // A licence the toolchain holds no text of (BSL-1.0): the text of the first crate that holds it alone.
    let mut standard = standard.clone();
    for (p, d, _) in &held {
        let found = licence_files(&d.folder)?;
        for (_, text) in &found {
            if let [id] = licences_in(text)[..] {
                standard
                    .entry(id.to_owned())
                    .or_insert_with(|| text.clone());
            }
        }
        files.insert(p, found);
    }
    let mut out = Vec::new();
    for (p, d, held_by) in held {
        let work = label(&p.0, &p.1);
        let all = files.remove(p).unwrap_or_default();
        let (notices, all): (Vec<_>, Vec<_>) = all.into_iter().partition(|(name, _)| {
            name.rsplit('/')
                .next()
                .is_some_and(|n| n.to_ascii_lowercase().starts_with("notice"))
        });
        let (inner, own): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|(name, _)| name.contains('/'));
        let fonts = p.0 == FONT_CRATE;
        if fonts && d.licence != format!("({FONT_CRATE_CODE}){FONT_CRATE_FONTS}") {
            return Err(format!(
                "{work} is under {:?} now; read its licences, then correct FONT_CRATE_CODE and FONT_CRATE_FONTS in \
                 xtask/src/notices.rs",
                d.licence
            ));
        }
        let expression = if fonts {
            FONT_CRATE_CODE
        } else {
            d.licence.as_str()
        };
        let (used, mut parts) = parts_of(&work, expression, &own, &d.authors, &standard)?;
        // Code of someone else inside the crate, with its own licence file next to it.
        for (path, text) in &inner {
            let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
            if fonts && folder == "fonts" {
                continue; // `crate_fonts` lists the fonts, each as a work of its own
            }
            let ids = licences_in(text);
            if ids.is_empty() {
                return Err(format!(
                    "{work}: {path} holds no licence of KNOWN in xtask/src/noticetext.rs; read it, then add it there"
                ));
            }
            for id in ids {
                let (holders, body) = split(id, text).map_err(|e| format!("{work}: {e}"))?;
                parts.push(Part {
                    id: id.to_owned(),
                    title: crate::noticetext::known(id)
                        .map_or(id, |k| k.title)
                        .to_owned(),
                    work: format!("{work}, folder {folder}"),
                    holders,
                    body,
                });
            }
        }
        for (path, text) in &notices {
            parts.push(whole(&work, &format!("{path} of {work}"), text));
        }
        out.push(Work {
            name: p.0.clone(),
            version: p.1.clone(),
            licence: d.licence.replace('/', " OR "),
            used,
            source: d.source.clone(),
            held_by,
            note: fonts.then(|| {
                "the licence used is that of its code; each of its fonts is listed under Fonts"
                    .to_owned()
            }),
            parts,
        });
    }
    Ok(out)
}

/// egui's default fonts ([`CRATE_FONTS`]), from the folder `fonts` of [`FONT_CRATE`].
fn crate_fonts(folder: &Path, held_by: &str) -> Result<Vec<Work>, String> {
    let mut present: Vec<String> = std::fs::read_dir(folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .filter(|n| n.to_ascii_lowercase().ends_with(".ttf"))
        .collect();
    present.sort();
    let mut listed: Vec<&str> = CRATE_FONTS.iter().flat_map(|f| f.files).copied().collect();
    listed.sort_unstable();
    if present != listed {
        return Err(format!(
            "{FONT_CRATE} holds the fonts {present:?}, CRATE_FONTS in xtask/src/notices.rs lists {listed:?}; read the \
             licence of each new font, then correct the list"
        ));
    }
    let mut out = Vec::new();
    for font in &CRATE_FONTS {
        let work = label(font.name, font.version);
        let text = read_text(&folder.join(font.text))?;
        if let (Some(holder), Some(file)) = (font.holder, font.files.first()) {
            let path = folder.join(file);
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            // The name table stores its strings in UTF-16, high byte first.
            let wide: Vec<u8> = holder.encode_utf16().flat_map(u16::to_be_bytes).collect();
            if !bytes.windows(wide.len()).any(|w| w == wide) {
                return Err(format!(
                    "{file} of {FONT_CRATE} does not hold the copyright line {holder:?} any more; correct CRATE_FONTS \
                     in xtask/src/notices.rs"
                ));
            }
        }
        let (used, mut parts) = if font.licence.contains("Bitstream-Vera") {
            (
                font.licence.to_owned(),
                vec![whole(
                    &work,
                    "MIT License and Bitstream Vera License (Hack font)",
                    &text,
                )],
            )
        } else {
            let files = [(font.text.to_owned(), text)];
            parts_of(&work, font.licence, &files, &[], &BTreeMap::new())?
        };
        if let Some(holder) = font.holder {
            for part in &mut parts {
                part.holders = vec![holder.to_owned()];
            }
        }
        out.push(Work {
            name: font.name.to_owned(),
            version: font.version.to_owned(),
            licence: font.licence.to_owned(),
            used,
            source: font.source.to_owned(),
            held_by: held_by.to_owned(),
            note: None,
            parts,
        });
    }
    Ok(out)
}

/// The fonts committed under `assets/fonts`.
fn own_fonts(repo: &Path) -> Result<Vec<Work>, String> {
    let fonts = repo.join("assets").join("fonts");
    let inter = label("Inter (font)", INTER);
    let inter_files = [(
        "Inter-LICENSE.txt".to_owned(),
        read_text(&fonts.join("Inter-LICENSE.txt"))?,
    )];
    let (used, parts) = parts_of(&inter, "OFL-1.1", &inter_files, &[], &BTreeMap::new())?;
    let lucide = label("Lucide (icon font)", LUCIDE);
    Ok(vec![
        Work {
            name: "Inter (font)".to_owned(),
            version: INTER.to_owned(),
            licence: "OFL-1.1".to_owned(),
            used,
            source: "https://github.com/rsms/inter".to_owned(),
            held_by: "perfy.exe".to_owned(),
            note: Some("cut down to the characters the window uses".to_owned()),
            parts,
        },
        Work {
            name: "Lucide (icon font)".to_owned(),
            version: LUCIDE.to_owned(),
            licence: "ISC AND MIT".to_owned(),
            used: "ISC AND MIT".to_owned(),
            source: "https://github.com/lucide-icons/lucide".to_owned(),
            held_by: "perfy.exe".to_owned(),
            note: Some("cut down to the icons the window uses".to_owned()),
            parts: vec![whole(
                &lucide,
                "ISC License, and MIT License for the icons from Feather (Lucide icon font)",
                &read_text(&fonts.join("Lucide-LICENSE.txt"))?,
            )],
        },
    ])
}

/// The text of an HTML fragment: tags removed, character references resolved.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            rest = rest.split_once('>').map_or("", |(_, after)| after);
            continue;
        }
        if c == '&'
            && let Some((name, after)) = rest[1..].split_once(';')
            && let Some(found) = reference(name)
        {
            out.push(found);
            rest = after;
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The character of an HTML reference, named or by number.
fn reference(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

/// A part of the standard library's own source with a licence of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct InTree {
    path: String,
    licence: String,
    holders: Vec<String>,
}

/// A crate inside the standard library, from its notices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StdCrate {
    name: String,
    version: String,
    url: String,
    licence: String,
    authors: Vec<String>,
    files: Vec<(String, String)>,
}

/// Reads `COPYRIGHT-library.html`: the parts of the library's own source and the crates it was built with.
fn library_notices(html: &str) -> Result<(Vec<InTree>, Vec<StdCrate>), String> {
    let (tree, crates) = html
        .split_once("id=\"out-of-tree-dependencies\"")
        .ok_or("the Rust library's notices hold no list of its crates")?;
    let field = |line: &str, name: &str| {
        plain(line)
            .trim()
            .strip_prefix(name)
            .map(|v| v.trim().to_owned())
    };
    let mut parts: Vec<InTree> = Vec::new();
    let mut in_path = false;
    for line in tree.lines() {
        if line.contains("<b>File/Directory:</b>") {
            parts.push(InTree::default());
            in_path = true;
        }
        let Some(part) = parts.last_mut() else {
            continue;
        };
        if let Some(v) = field(line, "License:") {
            part.licence = v;
            in_path = false;
        } else if let Some(v) = field(line, "Copyright:") {
            part.holders.push(format!("Copyright {v}"));
        } else if in_path {
            let text = plain(line);
            let text = text.trim().trim_start_matches("File/Directory:").trim();
            if !text.is_empty() {
                part.path = format!("{} {text}", part.path).trim().to_owned();
            }
        }
    }
    let mut out: Vec<StdCrate> = Vec::new();
    let mut text: Option<String> = None;
    for line in crates.lines() {
        if let Some(open) = &mut text {
            match line.split_once("</pre>") {
                None => {
                    open.push_str(line);
                    open.push('\n');
                }
                Some((last, _)) => {
                    open.push_str(last);
                    let whole = plain(open);
                    if let Some(f) = out.last_mut().and_then(|c| c.files.last_mut()) {
                        f.1 = whole;
                    }
                    text = None;
                }
            }
            continue;
        }
        if line.contains("<h3>") {
            out.push(StdCrate::default());
        }
        let Some(one) = out.last_mut() else { continue };
        if let Some(v) = field(line, "URL:") {
            let mut ends = v.rsplit('/');
            one.version = ends.next().unwrap_or_default().to_owned();
            one.name = ends.next().unwrap_or_default().to_owned();
            one.url = v;
        } else if let Some(v) = field(line, "License:") {
            one.licence = v;
        } else if let Some(v) = field(line, "Authors:") {
            one.authors = v
                .split(',')
                .map(without_address)
                .filter(|a| !a.is_empty())
                .collect();
        } else if line.contains("<summary>") {
            one.files
                .push((plain(line).trim().to_owned(), String::new()));
        } else if let Some((_, rest)) = line.split_once("<pre>") {
            text = Some(format!("{rest}\n"));
        }
    }
    if parts.is_empty()
        || out
            .iter()
            .any(|c| c.name.is_empty() || c.licence.is_empty())
    {
        return Err(
            "the Rust library's notices have another form than the one read here \
                    (xtask/src/notices.rs, library_notices)"
                .to_owned(),
        );
    }
    Ok((parts, out))
}

/// The versions of the crate `name` that `library`, a compiled Rust library, names in its source paths.
fn versions_in(library: &[u8], name: &str) -> BTreeSet<String> {
    let key = format!("{name}-");
    let key = key.as_bytes();
    library
        .windows(key.len())
        .enumerate()
        .filter(|(_, w)| *w == key)
        .filter_map(|(at, _)| {
            let version: String = library
                .get(at + key.len()..)?
                .iter()
                .take_while(|b| b.is_ascii_digit() || **b == b'.')
                .map(|b| char::from(*b))
                .collect();
            let version = version.trim_end_matches('.').to_owned();
            (version.split('.').count() == 3).then_some(version)
        })
        .collect()
}

/// The pinned toolchain as this module reads it.
struct Toolchain {
    version: String,
    notices: String,
    /// The licence texts it ships, by SPDX identifier.
    standard: BTreeMap<String, String>,
    /// Its compiled libraries for the Windows target: crate name and file.
    libraries: Vec<(String, PathBuf)>,
}

fn toolchain(repo: &Path) -> Result<Toolchain, String> {
    let pin = read_text(&repo.join("rust-toolchain.toml"))?;
    let version = pin
        .lines()
        .find_map(|l| l.trim().strip_prefix("channel = \"")?.strip_suffix('"'))
        .ok_or("rust-toolchain.toml names no channel")?
        .to_owned();
    // `<toolchain>\bin\cargo.exe`
    let root = Path::new(env!("CARGO"))
        .ancestors()
        .nth(2)
        .ok_or("the cargo that built xtask is in no toolchain folder")?;
    let missing = |what: &Path, e: std::io::Error| {
        format!(
            "{}: {e}. The Rust toolchain is not complete: run `rustup toolchain uninstall {version}`, then `rustup \
             toolchain install {version}`, and run this command again",
            what.display()
        )
    };
    let docs = root.join("share").join("doc").join("rust");
    let page = docs.join("COPYRIGHT-library.html");
    let notices = std::fs::read_to_string(&page).map_err(|e| missing(&page, e))?;
    let texts = docs.join("licenses");
    let mut standard = BTreeMap::new();
    for entry in std::fs::read_dir(&texts).map_err(|e| missing(&texts, e))? {
        let path = entry.map_err(|e| missing(&texts, e))?.path();
        if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
            standard.insert(id.to_owned(), read_text(&path)?);
        }
    }
    let folder = root
        .join("lib")
        .join("rustlib")
        .join(crate::inventory::TARGET)
        .join("lib");
    let mut libraries = Vec::new();
    for entry in std::fs::read_dir(&folder).map_err(|e| missing(&folder, e))? {
        let path = entry.map_err(|e| missing(&folder, e))?.path();
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some((name, _)) = file
            .strip_prefix("lib")
            .and_then(|n| n.strip_suffix(".rlib"))
            .and_then(|n| n.rsplit_once('-'))
        {
            libraries.push((name.to_owned(), path.clone()));
        }
    }
    libraries.sort();
    Ok(Toolchain {
        version,
        notices,
        standard,
        libraries,
    })
}

const RUST: &str = "Rust standard library";

/// The Rust standard library: its own source, then the crates compiled into it.
fn library_works(
    version: &str,
    notices: &str,
    libraries: &[(String, PathBuf)],
    standard: &BTreeMap<String, String>,
) -> Result<Vec<Work>, String> {
    let (parts, crates) = library_notices(notices)?;
    let first = parts.first().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for (n, part) in parts.iter().enumerate() {
        // A part under the licence and the holders of the whole adds nothing.
        let same = part.licence == first.licence && part.holders == first.holders;
        if (n > 0 && same) || NOT_ON_WINDOWS.contains(&part.path.as_str()) {
            continue;
        }
        let name = match (n, part.path.as_str()) {
            (0, _) => format!("{RUST} {version}"),
            (_, "") => format!("{RUST} {version}, files under {}", part.licence),
            (_, path) => format!("{RUST} {version}, {path}"),
        };
        let (used, mut texts) = parts_of(&name, &part.licence, &[], &[], standard)?;
        for t in &mut texts {
            t.holders.clone_from(&part.holders);
        }
        out.push(Work {
            name,
            version: String::new(),
            licence: part.licence.clone(),
            used,
            source: "https://github.com/rust-lang/rust".to_owned(),
            held_by: EVERY_PROGRAM.to_owned(),
            note: None,
            parts: texts,
        });
    }
    for (name, path) in libraries {
        if IN_TREE.contains(&name.as_str()) || NEVER_LINKED.contains(&name.as_str()) {
            continue;
        }
        let listed: Vec<&StdCrate> = crates
            .iter()
            .filter(|c| c.name.replace('-', "_") == *name)
            .collect();
        let Some(one) = listed.first() else {
            return Err(format!(
                "the Rust standard library holds {name}, which its notices do not list; read where it comes from, then \
                 correct IN_TREE in xtask/src/notices.rs"
            ));
        };
        // Several versions are listed when other parts of the library's workspace use them: the compiled library
        // names its own in its source paths.
        let inside = if listed.len() > 1 {
            let content = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            versions_in(&content, &one.name)
        } else {
            BTreeSet::new()
        };
        for c in &listed {
            if !inside.is_empty() && !inside.contains(&c.version) {
                continue;
            }
            let files: &Files = &c.files;
            let (used, parts) = parts_of(
                &label(&c.name, &c.version),
                &c.licence,
                files,
                &c.authors,
                standard,
            )?;
            out.push(Work {
                name: c.name.clone(),
                version: c.version.clone(),
                licence: c.licence.replace('/', " OR "),
                used,
                source: c.url.clone(),
                held_by: EVERY_PROGRAM.to_owned(),
                note: None,
                parts,
            });
        }
    }
    Ok(out)
}

/// SQLite, compiled into the collector through `libsqlite3-sys`, whose `sqlite3.h` names the version.
fn sqlite(header: &str, held_by: &str) -> Result<Work, String> {
    let version = header
        .lines()
        .find_map(|l| l.strip_prefix("#define SQLITE_VERSION "))
        .map(|v| v.trim().trim_matches('"').to_owned())
        .ok_or("sqlite3.h names no SQLITE_VERSION")?;
    if !header.contains("The author disclaims copyright to this source code.") {
        return Err(
            "sqlite3.h does not say any more that its author disclaims copyright; read its licence, then correct \
             xtask/src/notices.rs"
                .to_owned(),
        );
    }
    Ok(Work {
        name: "SQLite".to_owned(),
        version,
        licence: "public domain".to_owned(),
        used: "public domain".to_owned(),
        source: "https://sqlite.org".to_owned(),
        held_by: held_by.to_owned(),
        note: Some(
            "its authors gave up their copyright (https://sqlite.org/copyright.html), so it asks for no notice"
                .to_owned(),
        ),
        parts: Vec::new(),
    })
}

/// The files of the package that are not Perfy's own, and the C runtime inside Perfy's programs.
fn bundled(repo: &Path) -> Result<Vec<Work>, String> {
    let licence = read_text(&repo.join(crate::presentmon::LICENCE_PATH))?;
    let holder = licence
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("Copyright"))
        .ok_or_else(|| format!("{} names no holder", crate::presentmon::LICENCE_PATH))?;
    let modules: Vec<String> = crate::pawnio::FILES
        .iter()
        .map(|(name, _, _)| *name)
        .filter(|name| name.ends_with(".bin"))
        .map(|name| format!("pawnio\\{name}"))
        .collect();
    Ok(vec![
        Work {
            name: "PresentMon".to_owned(),
            version: crate::presentmon::RELEASE.to_owned(),
            licence: "MIT".to_owned(),
            used: "MIT".to_owned(),
            source: "https://github.com/GameTechDev/PresentMon".to_owned(),
            held_by: format!(
                "{} (installed with Frame timing)",
                crate::presentmon::FILE_NAME
            ),
            note: Some(format!(
                "{holder}. Its licence text is the file PresentMon-LICENSE.txt next to it"
            )),
            parts: Vec::new(),
        },
        Work {
            name: "PawnIO modules".to_owned(),
            version: crate::pawnio::RELEASE.to_owned(),
            licence: "LGPL-2.1-or-later".to_owned(),
            used: "LGPL-2.1-or-later".to_owned(),
            source: format!(
                "https://github.com/namazso/PawnIO.Modules, tag {} (commit {})",
                crate::pawnio::RELEASE,
                crate::pawnio::TAG_COMMIT
            ),
            held_by: format!("{} (installed with Hardware sensors)", modules.join(", ")),
            note: Some(
                "unchanged files of the official release. Its licence text is the file pawnio\\COPYING next to them"
                    .to_owned(),
            ),
            parts: Vec::new(),
        },
        Work {
            name: "Microsoft C and C++ runtime libraries".to_owned(),
            version: String::new(),
            licence: "Microsoft Visual Studio licence terms".to_owned(),
            used: "Microsoft Visual Studio licence terms".to_owned(),
            source: "https://visualstudio.microsoft.com".to_owned(),
            held_by: EVERY_PROGRAM.to_owned(),
            note: Some("the part that the Microsoft build tools put into every program".to_owned()),
            parts: Vec::new(),
        },
    ])
}

/// Runs a cargo command that only reads, offline.
fn cargo(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = crate::gaterun::output_within(
        Command::new(env!("CARGO")).args(args).current_dir(repo),
        crate::gaterun::TOOL_LIMIT,
    )
    .map_err(|e| format!("cannot run cargo {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        return Err(format!(
            "cargo {} failed: {}\n  When the source of a crate is missing on this PC, run `cargo fetch --locked` once \
             with an Internet connection, then run this command again",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| "cargo printed text that is not UTF-8".to_owned())
}

/// The text [`FILE`] must hold.
pub fn build(repo: &Path) -> Result<String, String> {
    let mut args = vec![
        "tree",
        "--locked",
        "--offline",
        "--target",
        crate::inventory::TARGET,
        "--edges",
        "normal",
        "--prefix",
        "depth",
        "--format",
        "|{p}",
    ];
    for package in crate::msi::PAYLOAD {
        args.extend(["--package", package]);
    }
    let tree = Tree::read(&cargo(repo, &args)?)?;
    if tree.roots.len() != crate::msi::PAYLOAD.len() {
        return Err(format!(
            "cargo tree lists the programs {:?}, expected {:?}",
            tree.roots,
            crate::msi::PAYLOAD
        ));
    }
    let about = described(&cargo(
        repo,
        &[
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--filter-platform",
            crate::inventory::TARGET,
        ],
    )?)?;
    let rust = toolchain(repo)?;
    let mut crates = crate_works(&tree, &about, &rust.standard)?;
    let folder_of = |name: &str| {
        let work = crates.iter().find(|w| w.name == name).ok_or_else(|| {
            format!("no program links {name} any more; correct xtask/src/notices.rs")
        })?;
        let folder = about
            .get(&(work.name.clone(), work.version.clone()))
            .map(|d| d.folder.clone())
            .unwrap_or_default();
        Ok::<_, String>((folder, work.held_by.clone()))
    };
    let (folder, held_by) = folder_of(FONT_CRATE)?;
    let mut fonts = own_fonts(repo)?;
    fonts.extend(crate_fonts(&folder.join("fonts"), &held_by)?);
    let (folder, held_by) = folder_of("libsqlite3-sys")?;
    let header = read_text(&folder.join("sqlite3").join("sqlite3.h"))?;
    let mut others = vec![sqlite(&header, &held_by)?];
    others.extend(bundled(repo)?);

    let mut library = library_works(
        &rust.version,
        &rust.notices,
        &rust.libraries,
        &rust.standard,
    )?;
    // A crate that a program links and the standard library holds too is one work, in every program.
    library.retain(
        |w| match crates.iter_mut().find(|c| c.label() == w.label()) {
            Some(c) => {
                EVERY_PROGRAM.clone_into(&mut c.held_by);
                false
            }
            None => true,
        },
    );
    render(
        INTRODUCTION,
        &[
            (
                "Programs, modules and libraries that are not written in Rust",
                others,
            ),
            ("Fonts", fonts),
            (
                "The Rust standard library and the libraries inside it",
                library,
            ),
            ("Rust libraries", crates),
        ],
    )
}

/// The problem of a committed file `have` against the fresh text `want`: the first line that differs, and what to run.
pub fn difference(have: &str, want: &str) -> Option<String> {
    if have == want {
        return None;
    }
    let (mut old, mut new) = (have.lines(), want.lines());
    let mut number = 0_usize;
    let (was, is) = loop {
        number += 1;
        match (old.next(), new.next()) {
            (Some(a), Some(b)) if a == b => {}
            (None, None) => break ("other line ends", "LF line ends"),
            (a, b) => {
                break (
                    a.unwrap_or("the end of the file"),
                    b.unwrap_or("the end of the file"),
                );
            }
        }
    };
    Some(format!(
        "{FILE} does not match what the package ships: line {number} is {was:?}, it must be {is:?}. Run `{COMMAND}`, \
         read the change with `git diff {FILE}`, and commit the file"
    ))
}

/// Problems of the working tree's [`FILE`] against a fresh build.
pub fn problems(repo: &Path) -> Vec<String> {
    current(repo).err().into_iter().collect()
}

/// The working tree's [`FILE`], which the package installs, when it names what the package ships.
pub fn current(repo: &Path) -> Result<String, String> {
    let want = build(repo).map_err(|e| format!("{FILE}: {e}"))?;
    let have = std::fs::read_to_string(repo.join(FILE))
        .map_err(|e| format!("{FILE}: {e}. Run `{COMMAND}` and commit the file"))?;
    match difference(&have, &want) {
        None => Ok(have),
        Some(problem) => Err(problem),
    }
}

/// Writes [`FILE`].
pub fn write(repo: &Path) -> Result<(), String> {
    let text = build(repo)?;
    std::fs::write(repo.join(FILE), &text).map_err(|e| format!("{FILE}: {e}"))?;
    println!(
        "licence: {FILE} written ({} lines, {} bytes)",
        text.lines().count(),
        text.len()
    );
    Ok(())
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
