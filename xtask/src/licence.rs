//! Licence scan over the files of the git index (what a commit contains) and over the index with the working-tree
//! changes laid over it (item 228: the gate runs before `git add`): no vendor SDK headers, no
//! executables or archives outside the allow-list (by extension or by content), no AMD copyright notices
//! outside vendored MIT code (also when split across lines or comment markers), and PawnIO modules only
//! with their LGPL text. The same pass refuses control characters in text files (`textcheck`, BC-38) and any
//! Rust source that names the `amd-adlx` helper loader (`adlxref`). Binary assets under `assets/` (the icon
//! rasters, M5.9) are allowed only with the exact SHA-256 recorded in [`HASHED_ASSETS`], or as one of the files
//! `cargo xtask icon` generates, which must equal a fresh build from the indexed rasters (`icon::index_problems`).

use std::collections::HashMap;
use std::path::Path;

/// File names of vendor SDK headers that must never be committed (AMD licence terms forbid it).
const FORBIDDEN_HEADERS: &[&str] = &[
    // AMD Ryzen Master SDK
    "iplatform.h",
    "idevicemanager.h",
    "idevice.h",
    "icpuex.h",
    "ibiosex.h",
    "devicetype.h",
    "globaldef.h",
    // AMD ADLX SDK
    "adlx.h",
    "adlxdefines.h",
    "adlxhelper.h",
    "adlxversion.h",
    "isystem.h",
    // AMD ADL SDK (we hand-write the few FFI declarations instead of vendoring headers)
    "adl_sdk.h",
    "adl_defines.h",
    "adl_structures.h",
];

/// Header-name prefixes that are also forbidden (numbered ADLX interface headers).
const FORBIDDEN_HEADER_PREFIXES: &[&str] = &["iperformancemonitoring"];

/// Binary file extensions that need an explicit allow-list entry.
const BINARY_EXTENSIONS: &[&str] = &[
    "dll", "sys", "lib", "exe", "cat", "msi", "cab", "ocx", "drv",
];

/// Tracked binaries that are allowed (repository-relative, forward slashes). Empty today.
const ALLOWED_BINARIES: &[&str] = &[];

/// Binary assets allowed with their exact content (repository-relative path, SHA-256 in lower-case hex). Every
/// file under `assets/` other than a text source (see [`ASSET_TEXT_EXTENSIONS`]) needs an entry, and every entry
/// must be in the index. The icon rasters are rendered from `assets/icon/*.svg` by `scripts/dev/render-icon.ps1`
/// (M5.9); a new render is reviewed by eye before its hashes are recorded here.
pub const HASHED_ASSETS: &[(&str, &str)] = &[
    (
        "assets/icon/png/perfy-256.png",
        "48892d8922a8af7556fc019e40833245fd12d2d7ed69a120f24fd6127c631384",
    ),
    (
        "assets/icon/png/perfy-128.png",
        "bf81ca833bdd6085c425ad9a33abc868048c2c2f05b35d1b59eaadfc2c995403",
    ),
    (
        "assets/icon/png/perfy-64.png",
        "cd7ae68caa16d692487f6107b9a59e6d4c6657f26ef206fdddc4bdecc2b30632",
    ),
    (
        "assets/icon/png/perfy-48.png",
        "c432504a3929a154e3b38e6244a7df6e89b9df435e6e6a6dfea2ba69958a50e9",
    ),
    (
        "assets/icon/png/perfy-32.png",
        "861f25031ae5b7926a5a46c0c7068250271e98ea9eeb8da80cf2ef97035e2fea",
    ),
    (
        "assets/icon/png/perfy-24.png",
        "bc126516e980db03368da98f4d151f8e1a329a2b687841c6c0ab62b34cd7bc44",
    ),
    (
        "assets/icon/png/perfy-20.png",
        "76ed30e19a7cd6f8653098b2507d4012761b9c153852e9869097642005a5f8db",
    ),
    (
        "assets/icon/png/perfy-16.png",
        "8ecdedcee1b93c2b283f4c391da31a19ec31e8db46f2d72a9027d4265b6da0f7",
    ),
    // DEC-174: the embedded fonts, cut down from Inter 4.1 and lucide-static 1.61.0, their licence texts unchanged
    // from the releases, and the icon names kept (provenance and steps: assets/fonts/README.md).
    (
        "assets/fonts/Inter-Regular.subset.ttf",
        "7de35f58ee54b05cde64ec5d537d425612f9b6770e6df065ee24eb2d23d02e92",
    ),
    (
        "assets/fonts/Inter-Medium.subset.ttf",
        "c5e06845217a8e54042b6ac73a449acef98ebafafeedb70d1e89aee05692be32",
    ),
    (
        "assets/fonts/Inter-SemiBold.subset.ttf",
        "17f12cb9e4bfa3163b539e6ca63f2a3ce27fd9d638c697e3285cc7240f115480",
    ),
    (
        "assets/fonts/lucide.subset.ttf",
        "02f8cb1c992bcc9b5df65008ae692b7cb1a283bfb4bd4ddadf90b35090dde23b",
    ),
    (
        "assets/fonts/Inter-LICENSE.txt",
        "262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a",
    ),
    (
        "assets/fonts/Lucide-LICENSE.txt",
        "b495047bd93a9b06913511076f504daba17d5bbeb3e0650f3bb53a4220329c57",
    ),
    (
        "assets/fonts/icons.txt",
        "327730d5b6b73171648c460a6995d620c95fcd320375b5b555f89637906b0e2d",
    ),
];

/// Extensions of the text sources under `assets/` that need no [`HASHED_ASSETS`] entry.
const ASSET_TEXT_EXTENSIONS: &[&str] = &["svg", "md"];

/// The recorded SHA-256 of `rel` when it is a binary asset under `assets/` on `allowed` (`Ok(None)` for any other
/// path, a text source or a generated icon file), or the problem when such an asset is not on `allowed`.
fn listed_asset<'a>(allowed: &[(&str, &'a str)], rel: &str) -> Result<Option<&'a str>, String> {
    if !rel.starts_with("assets/") {
        return Ok(None);
    }
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if ASSET_TEXT_EXTENSIONS.contains(&ext) {
        return Ok(None);
    }
    if crate::icon::GENERATED.contains(&rel) {
        return Ok(None); // checked by icon::index_problems
    }
    match allowed.iter().find(|(path, _)| *path == rel) {
        None => Err(format!(
            "{rel}: binary asset is not on the hashed allow-list"
        )),
        Some((_, want)) => Ok(Some(want)),
    }
}

/// Problems of one path against an asset allow-list: a binary file under `assets/` that is not listed, or whose
/// content differs from the recorded SHA-256.
fn asset_problems_in(allowed: &[(&str, &str)], rel: &str, content: &[u8]) -> Vec<String> {
    match listed_asset(allowed, rel) {
        Err(problem) => vec![problem],
        Ok(None) => Vec::new(),
        Ok(Some(want)) => {
            // `sha256::hex` prints upper case (as Get-FileHash does); the list records lower case.
            let got = crate::sha256::hex(&crate::sha256::sha256(content)).to_ascii_lowercase();
            if got == *want {
                Vec::new()
            } else {
                vec![format!(
                    "{rel}: SHA-256 {got} differs from the allow-list ({want})"
                )]
            }
        }
    }
}

/// Third-party executables the MSI bundles but the repository never holds (M8.1, DEC-95): (installed file name,
/// committed licence text, its SHA-256). The executable itself stays outside the repository (it is refused by
/// name here, and as a binary by [`path_problems`]); its licence text must be in the index, unchanged, because
/// the installer ships it next to the executable.
pub const BUNDLED_EXECUTABLES: &[(&str, &str, &str)] = &[(
    crate::presentmon::FILE_NAME,
    crate::presentmon::LICENCE_PATH,
    crate::presentmon::LICENCE_SHA256,
)];

/// Vendor files the broker loads but the repository never holds (M9.1): the pinned PawnIO modules, fetched by
/// `cargo xtask tools pawnio-modules-fetch` with their licence text, and IntelMSR, not pinned yet (N3B-F11).
/// Refused by file name in any folder.
pub const NEVER_COMMITTED: &[&str] = &crate::pawnio::NEVER_COMMITTED;

/// Problems of the index paths against `names`: a file with one of these names, in any folder.
fn never_committed_problems_in<'a>(
    names: &[&str],
    paths: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let mut out: Vec<String> = paths
        .filter(|p| {
            p.rsplit('/')
                .next()
                .is_some_and(|n| names.iter().any(|x| n.eq_ignore_ascii_case(x)))
        })
        .map(|p| format!("{p}: a PawnIO vendor module is never committed (a pinned one is fetched by cargo xtask tools)"))
        .collect();
    out.sort_unstable();
    out
}

/// Problems of the paths `by_path` holds against the executables of `bundled`: one of them committed, in any
/// folder.
fn bundled_name_problems_in(
    bundled: &[(&str, &str, &str)],
    by_path: &HashMap<&str, &[u8]>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (exe, _, _) in bundled {
        let mut committed: Vec<&str> = by_path
            .keys()
            .copied()
            .filter(|p| {
                p.rsplit('/')
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(exe))
            })
            .collect();
        committed.sort_unstable();
        for path in committed {
            out.push(format!(
                "{path}: the bundled executable {exe} is never committed (it is fetched by cargo xtask tools)"
            ));
        }
    }
    out
}

/// Problems of the index (`by_path`: repository-relative path to content) against `bundled`.
fn bundled_problems_in(
    bundled: &[(&str, &str, &str)],
    by_path: &HashMap<&str, &[u8]>,
) -> Vec<String> {
    let mut out = bundled_name_problems_in(bundled, by_path);
    for (exe, licence, want) in bundled {
        match by_path.get(licence) {
            None => out.push(format!(
                "{licence}: the licence text of the bundled {exe} is not in the index"
            )),
            Some(content) => {
                let got = crate::sha256::hex(&crate::sha256::sha256(content)).to_ascii_lowercase();
                if got != *want {
                    out.push(format!(
                        "{licence}: SHA-256 {got} differs from the pinned licence text ({want})"
                    ));
                }
            }
        }
    }
    out
}

/// Directories holding vendored MIT-licensed vendor code, where AMD copyright notices are expected.
const VENDORED_MIT_DIRS: &[&str] = &[];

// Split so that this source file does not contain the notice it searches for.
const AMD_NOTICE: &str = concat!("advanced micro devices, inc.", " all rights reserved");
const LGPL_MARKER: &str = "gnu lesser general public license";

/// Magic numbers of executables and archives: PE/DOS, ELF, Mach-O, MSI and other compound files,
/// cabinet, ZIP.
const MAGIC: &[&[u8]] = &[
    b"MZ",
    b"\x7fELF",
    &[0xCF, 0xFA, 0xED, 0xFE],
    &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1],
    b"MSCF",
    b"PK\x03\x04",
];

/// Whether `content` starts like an executable or an archive, whatever the file name.
pub fn executable_or_archive(content: &[u8]) -> bool {
    MAGIC.iter().any(|m| content.starts_with(m))
}

/// Lower-case text with every run of whitespace and comment markers (`/ * # ; !`) collapsed into one
/// space, so that a notice split across lines or comment styles still matches.
fn normalised_text(content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len());
    for &b in content {
        let b = b.to_ascii_lowercase();
        if b.is_ascii_whitespace() || b"/*#;!".contains(&b) {
            if out.last() != Some(&b' ') {
                out.push(b' ');
            }
        } else {
            out.push(b);
        }
    }
    out
}

/// Problems for one repository-relative path (`rel` uses forward slashes) with its content.
pub fn path_problems(rel: &str, content: &[u8], sibling_licence: Option<&[u8]>) -> Vec<String> {
    let mut out = Vec::new();
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    if FORBIDDEN_HEADERS.contains(&name.as_str())
        || (name.ends_with(".h")
            && FORBIDDEN_HEADER_PREFIXES
                .iter()
                .any(|p| name.starts_with(p)))
    {
        out.push(format!("{rel}: vendor SDK header must not be committed"));
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if (BINARY_EXTENSIONS.contains(&ext) || executable_or_archive(content))
        && !ALLOWED_BINARIES.contains(&rel)
    {
        out.push(format!("{rel}: binary file is not on the allow-list"));
    }
    let in_vendored = VENDORED_MIT_DIRS.iter().any(|d| rel.starts_with(d));
    if !in_vendored {
        let text = normalised_text(content);
        if text
            .windows(AMD_NOTICE.len())
            .any(|w| w == AMD_NOTICE.as_bytes())
        {
            out.push(format!(
                "{rel}: AMD copyright notice outside vendored MIT code"
            ));
        }
    }
    let is_pawnio_module = rel.to_ascii_lowercase().contains("pawnio") && ext == "bin";
    if is_pawnio_module {
        let has_lgpl = sibling_licence.is_some_and(|l| {
            l.to_ascii_lowercase()
                .windows(LGPL_MARKER.len())
                .any(|w| w == LGPL_MARKER.as_bytes())
        });
        if !has_lgpl {
            out.push(format!(
                "{rel}: PawnIO module without its LGPL licence text next to it"
            ));
        }
    }
    out
}

/// The licence scan over the files of the git index and over the index with the working-tree changes laid over it
/// (item 228), a problem found in both reported once; then the committed third-party notices against what the package
/// ships (item 713).
pub fn problems(repo: &Path) -> Vec<String> {
    let mut out = match crate::index::files(repo) {
        Ok(files) => problems_in(&files),
        Err(e) => return vec![e],
    };
    match crate::index::files_with_worktree(repo) {
        Ok(files) => {
            for p in problems_in(&files) {
                if !out.contains(&p) {
                    out.push(format!("{p} (working tree)"));
                }
            }
        }
        Err(e) => out.push(e),
    }
    out.extend(crate::notices::problems(repo));
    out
}

/// The licence scan over `files`: the index, or the files of a committed tree (`cargo xtask snapshot` scans the
/// tree it publishes).
pub fn problems_in(files: &[crate::index::IndexFile]) -> Vec<String> {
    let by_path: HashMap<&str, &[u8]> = files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_slice()))
        .collect();
    let mut out = Vec::new();
    for f in files {
        out.extend(file_problems(f, &by_path));
        out.extend(asset_problems_in(HASHED_ASSETS, &f.path, &f.content));
    }
    out.extend(crate::icon::index_problems(&by_path));
    out.extend(bundled_problems_in(BUNDLED_EXECUTABLES, &by_path));
    out.extend(never_committed_problems_in(
        NEVER_COMMITTED,
        by_path.keys().copied(),
    ));
    for (path, _) in HASHED_ASSETS {
        if !by_path.contains_key(path) {
            out.push(format!(
                "{path}: on the hashed allow-list but not in the index"
            ));
        }
    }
    out
}

/// The rules of one file of `by_path` that need no other file than its sibling `LICENSE` (when `by_path` holds it):
/// [`path_problems`], the text check and the helper-loader reference.
fn file_problems(f: &crate::index::IndexFile, by_path: &HashMap<&str, &[u8]>) -> Vec<String> {
    let licence_path = match f.path.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/LICENSE"),
        None => "LICENSE".to_owned(),
    };
    let licence = by_path.get(licence_path.as_str()).copied();
    let mut out = path_problems(&f.path, &f.content, licence);
    out.extend(crate::textcheck::path_problems(&f.path, &f.content));
    out.extend(crate::adlxref::path_problems(&f.path, &f.content));
    out
}

/// The licence scan over the files one commit adds or changes (`cargo xtask snapshot --replay` checks each
/// replayed commit this way, then the final tree with [`problems_in`]): the rules of each file, a binary asset
/// that is not on [`HASHED_ASSETS`], and the names that are never committed. The rules over the whole tree are
/// left to the final scan: the hashed assets present with today's SHA-256 (an asset of an earlier commit may
/// predate today's hash), the generated icon files and the pinned licence texts of the bundled executables. A
/// sibling `LICENSE` counts only when the same commit changes it.
pub fn changed_problems_in(files: &[crate::index::IndexFile]) -> Vec<String> {
    let by_path: HashMap<&str, &[u8]> = files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_slice()))
        .collect();
    let mut out = Vec::new();
    for f in files {
        out.extend(file_problems(f, &by_path));
        if let Err(problem) = listed_asset(HASHED_ASSETS, &f.path) {
            out.push(problem);
        }
    }
    out.extend(bundled_name_problems_in(BUNDLED_EXECUTABLES, &by_path));
    out.extend(never_committed_problems_in(
        NEVER_COMMITTED,
        by_path.keys().copied(),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M9.1: the pinned PawnIO modules are refused by name in any folder, whatever their content; so is IntelMSR,
    /// which has no pin yet, also outside a folder named after PawnIO (N3B-F11).
    #[test]
    fn pinned_vendor_modules_are_refused_by_name() {
        let paths = [
            "docs/a.md",
            "assets/pawnio/LpcIO.bin",
            "x/amdfamily17.BIN",
            "SmbusPIIX4.bin",
            "crates/perfy-broker/tests/fixtures/IntelMSR.bin",
            "intelmsr.bin.txt",
        ];
        let found = never_committed_problems_in(NEVER_COMMITTED, paths.into_iter());
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(
            found.iter().any(|p| p.contains("IntelMSR.bin")),
            "{found:?}"
        );
        assert!(found.iter().all(|p| p.contains("never committed")));
    }

    fn file(path: &str, content: &[u8]) -> crate::index::IndexFile {
        crate::index::IndexFile {
            path: path.to_owned(),
            content: content.to_vec(),
        }
    }

    /// The scan of the files one commit changes applies the rules of each file and the never-committed names, and
    /// an unlisted binary asset is refused; the whole-tree rules are not applied to the subset: a hashed asset
    /// absent or at another content (an earlier version of it), the icon files and the bundled licence texts.
    #[test]
    fn the_changed_files_scan_applies_the_rules_of_each_file_only() {
        let (listed, _) = HASHED_ASSETS[0];
        assert!(
            changed_problems_in(&[file("docs/a.md", b"text\n"), file(listed, b"older content")])
                .is_empty()
        );
        let found = changed_problems_in(&[
            file("x/y.dll", b"MZ"),
            file("assets/unlisted.png", b"\x89PNG"),
            file("x/SmbusPIIX4.bin", b"module"),
            file("docs/b.md", b"a\x08b\n"),
            file(&format!("x/{}", BUNDLED_EXECUTABLES[0].0), b"MZ"),
        ]);
        for expected in [
            "x/y.dll: binary file",
            "assets/unlisted.png: binary asset is not on the hashed allow-list",
            "x/SmbusPIIX4.bin: a PawnIO vendor module is never committed",
            "docs/b.md",
            "the bundled executable",
        ] {
            assert!(
                found
                    .iter()
                    .any(|p| p.starts_with(expected) || p.contains(expected)),
                "{expected}: {found:?}"
            );
        }
        assert!(changed_problems_in(&[]).is_empty());
    }

    #[test]
    fn vendor_headers_are_rejected_by_name() {
        assert_eq!(path_problems("third_party/ICPUEx.h", b"", None).len(), 1);
        assert_eq!(
            path_problems("x/IPerformanceMonitoring3.h", b"", None).len(),
            1
        );
        assert!(path_problems("docs/design/sensors.md", b"mentions ICPUEx.h", None).is_empty());
    }

    #[test]
    fn binaries_need_an_allow_list_entry() {
        assert_eq!(path_problems("tools/helper.dll", b"MZ", None).len(), 1);
        assert!(path_problems("tests/fixtures/smbios.bin", b"\x00\x01", None).is_empty());
    }

    #[test]
    fn executables_and_archives_are_found_by_content_whatever_their_name() {
        for content in [
            &b"MZ\x90\x00"[..],
            b"\x7fELF\x02",
            &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0],
            b"MSCF\x00",
            b"PK\x03\x04rest",
        ] {
            assert_eq!(
                path_problems("tests/fixtures/x.bin", content, None).len(),
                1
            );
            assert_eq!(path_problems("tools/no-extension", content, None).len(), 1);
        }
        assert!(path_problems("docs/a.md", b"# MZ is not at the start", None).is_empty());
    }

    #[test]
    fn amd_notices_are_rejected_outside_vendored_code() {
        let text = concat!(
            "// Copyright Advanced Micro Devices, Inc.",
            " All rights reserved."
        )
        .as_bytes();
        assert_eq!(path_problems("crates/x/src/lib.rs", text, None).len(), 1);
        let split = concat!(
            "/*\n * Copyright (c) Advanced Micro Devices, Inc.\n *",
            " All rights reserved.\n */"
        )
        .as_bytes();
        assert_eq!(path_problems("crates/x/src/shim.cpp", split, None).len(), 1);
        let hashes = concat!(
            "# Advanced   Micro Devices, Inc.\r\n#",
            " ALL RIGHTS RESERVED"
        )
        .as_bytes();
        assert_eq!(path_problems("scripts/x.ps1", hashes, None).len(), 1);
    }

    #[test]
    fn binary_assets_need_a_hashed_allow_list_entry() {
        let found = asset_problems_in(&[], "assets/icon/png/perfy-16.png", b"\x89PNG");
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[test]
    fn binary_assets_must_match_their_recorded_hash() {
        // SHA-256 of "abc" (FIPS 180-2 test vector).
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let list = [("assets/x.png", abc)];
        assert!(asset_problems_in(&list, "assets/x.png", b"abc").is_empty());
        assert_eq!(asset_problems_in(&list, "assets/x.png", b"abd").len(), 1);
    }

    #[test]
    fn asset_text_sources_and_files_outside_assets_need_no_entry() {
        assert!(asset_problems_in(&[], "assets/icon/perfy.svg", b"<svg/>").is_empty());
        assert!(asset_problems_in(&[], "assets/icon/README.md", b"# x").is_empty());
        assert!(asset_problems_in(&[], "docs/screenshots/now-dark.png", b"\x89PNG").is_empty());
    }

    #[test]
    fn the_recorded_asset_hashes_are_lower_case_sha256_hex() {
        for (path, hash) in HASHED_ASSETS {
            assert!(path.starts_with("assets/"), "{path}");
            assert_eq!(hash.len(), 64, "{path}");
            assert!(
                hash.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "{path}"
            );
        }
    }

    #[test]
    fn a_bundled_executable_needs_its_pinned_licence_text_and_is_never_committed() {
        let licence = b"MIT text";
        let want = crate::sha256::hex(&crate::sha256::sha256(licence)).to_ascii_lowercase();
        let bundled = [(
            "Tool-1.0-x64.exe",
            "installer/third-party/Tool-LICENSE.txt",
            want.as_str(),
        )];
        let mut index: HashMap<&str, &[u8]> = HashMap::new();
        assert_eq!(
            bundled_problems_in(&bundled, &index).len(),
            1,
            "licence missing"
        );
        index.insert("installer/third-party/Tool-LICENSE.txt", b"changed");
        assert_eq!(
            bundled_problems_in(&bundled, &index).len(),
            1,
            "licence changed"
        );
        index.insert("installer/third-party/Tool-LICENSE.txt", licence);
        assert!(bundled_problems_in(&bundled, &index).is_empty());
        index.insert("vendor/TOOL-1.0-X64.EXE", b"MZ");
        let p = bundled_problems_in(&bundled, &index);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("never committed"));
    }

    #[test]
    fn the_presentmon_licence_text_in_the_repository_is_the_pinned_one() {
        let text = std::fs::read(crate::repo_root().join(crate::presentmon::LICENCE_PATH))
            .expect("the PresentMon licence text");
        let got = crate::sha256::hex(&crate::sha256::sha256(&text)).to_ascii_lowercase();
        assert_eq!(got, crate::presentmon::LICENCE_SHA256);
    }

    #[test]
    fn pawnio_modules_need_the_lgpl_text() {
        assert_eq!(
            path_problems("assets/pawnio/LpcIO.bin", b"\x00", None).len(),
            1
        );
        let lgpl = b"GNU LESSER GENERAL PUBLIC LICENSE Version 2.1";
        assert!(path_problems("assets/pawnio/LpcIO.bin", b"\x00", Some(lgpl)).is_empty());
    }
}
