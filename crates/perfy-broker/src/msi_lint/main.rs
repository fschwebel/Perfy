//! `perfy-msi-lint`: the MSI table lint of `cargo xtask msi` (architecture.md §7.8, SG2-17 to SG2-32).
//!
//! It reads the built package through `msi.dll`, read-only (`MSIDBOPEN_READONLY`; nothing is installed), and
//! fails on anything unexpected: the rules of `rules.rs` (custom actions, their types, sources, conditions and
//! sequence, services, service configuration and permissions, registry, features, directories, shortcut,
//! absent tables, formatted columns, summary information, the setup dialogs and the SDK detection of DEC-79 /
//! DEC-114), the custom-action DLL in the Binary table (its
//! SHA-256 must equal the audited build output), the application icon in the Icon table (its SHA-256 must equal
//! the committed `assets/icon/perfy.ico`, M5.9), the payload (the embedded cabinet is expanded with System32
//! `expand.exe` into a scratch folder and every file compared with the release build) and the reviewed golden
//! form of every table (`installer/expected/tables.txt`).
//!
//! Usage: `perfy-msi-lint <package.msi> --release <dir> --golden <file> --work <dir> --vcruntime-min <a.b.c.d>
//! --vcruntime-search <a.b.c.d> --icon <perfy.ico> [--pinned <file>=<sha256>]... [--bless]` (the VC runtime
//! prerequisite pinned in `xtask/src/vcredist.rs`; `--pinned`: a bundled third-party payload file, PresentMon at
//! M8, whose packed bytes must have this SHA-256 besides equalling the release folder's copy).
//!
//! A development tool built in the `perfy-broker` package next to the custom-action DLL, whose constants
//! (`setup/plan.rs`) it shares; it is not shipped.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod golden;
mod model;
#[path = "../setup/plan.rs"]
#[allow(dead_code)]
mod plan;
mod rules;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

struct Args {
    msi: PathBuf,
    release: PathBuf,
    golden: PathBuf,
    work: PathBuf,
    vc: rules::VcRuntime,
    icon: PathBuf,
    /// Payload files with a pinned SHA-256 (file name, lower-case hex).
    pinned: Vec<(String, String)>,
    bless: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut msi = None;
    let mut release = None;
    let mut golden = None;
    let mut work = None;
    let mut vc_min = None;
    let mut vc_search = None;
    let mut icon = None;
    let mut pinned = Vec::new();
    let mut bless = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| {
            it.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{what} needs a value"))
        };
        match a.as_str() {
            "--release" => release = Some(value("--release")?),
            "--golden" => golden = Some(value("--golden")?),
            "--work" => work = Some(value("--work")?),
            "--vcruntime-min" => vc_min = Some(value("--vcruntime-min")?),
            "--vcruntime-search" => vc_search = Some(value("--vcruntime-search")?),
            "--icon" => icon = Some(value("--icon")?),
            "--pinned" => {
                let v = value("--pinned")?.to_string_lossy().into_owned();
                let (file, hash) = v
                    .split_once('=')
                    .filter(|(f, h)| {
                        !f.is_empty() && h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    .ok_or("--pinned needs <file>=<sha256>")?;
                pinned.push((file.to_owned(), hash.to_ascii_lowercase()));
            }
            "--bless" => bless = true,
            other if !other.starts_with('-') && msi.is_none() => msi = Some(PathBuf::from(other)),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    Ok(Args {
        msi: msi.ok_or("no package given")?,
        release: release.ok_or("--release is required")?,
        golden: golden.ok_or("--golden is required")?,
        work: work.ok_or("--work is required")?,
        vc: rules::VcRuntime {
            min: vc_min
                .ok_or("--vcruntime-min is required")?
                .to_string_lossy()
                .into_owned(),
            search: vc_search
                .ok_or("--vcruntime-search is required")?
                .to_string_lossy()
                .into_owned(),
        },
        icon: icon.ok_or("--icon is required")?,
        pinned,
        bless,
    })
}

/// The problem of a packed payload file whose SHA-256 differs from its `--pinned` value (names compare
/// case-insensitively, as Windows file names).
fn pin_problem(pinned: &[(String, String)], long: &str, hash: &str) -> Option<String> {
    pinned
        .iter()
        .find(|(f, _)| f.eq_ignore_ascii_case(long))
        .filter(|(_, want)| want != hash)
        .map(|(_, want)| format!("payload {long} sha256 {hash} differs from its pin {want}"))
}

/// The problems of `--pinned` files that the File table does not hold.
fn unpacked_pins(pinned: &[(String, String)], files: &[String]) -> Vec<String> {
    pinned
        .iter()
        .filter(|(file, _)| !files.iter().any(|f| f.eq_ignore_ascii_case(file)))
        .map(|(file, _)| format!("the pinned payload {file} is not in the File table"))
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    perfy_win::sha256::sha256(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Expands the embedded cabinet into `work\payload` and compares every file with the release build.
fn payload_problems(package: &model::Package, msi: &Path, args: &Args) -> Vec<String> {
    let mut out = Vec::new();
    let cab_dir = args.work.join("payload");
    let _ = std::fs::remove_dir_all(&cab_dir);
    if let Err(e) = std::fs::create_dir_all(&cab_dir) {
        return vec![format!("{}: {e}", cab_dir.display())];
    }
    let cabinets = match rules::embedded_cabinets(package) {
        Ok(c) => c,
        Err(e) => return vec![e],
    };
    let streams = match perfy_win::msi::Database::open_readonly(&msi.to_string_lossy())
        .and_then(|db| db.table("_Streams"))
    {
        Ok(t) => t,
        Err(e) => return vec![format!("_Streams: {e}")],
    };
    for cabinet in cabinets {
        let Some(row) = streams
            .rows
            .iter()
            .find(|r| r.first().map(perfy_win::msi::Field::text).as_deref() == Some(&cabinet))
        else {
            out.push(format!("the cabinet stream {cabinet} is missing"));
            continue;
        };
        let Some(perfy_win::msi::Field::Stream(bytes)) = row.get(1) else {
            out.push(format!("the cabinet {cabinet} is not a stream"));
            continue;
        };
        let cab = args.work.join(&cabinet);
        if let Err(e) = std::fs::write(&cab, bytes) {
            out.push(format!("{}: {e}", cab.display()));
            continue;
        }
        let status = std::process::Command::new(r"C:\Windows\System32\expand.exe")
            .arg(&cab)
            .arg("-F:*")
            .arg(&cab_dir)
            .stdout(std::process::Stdio::null())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            out.push(format!("expand.exe could not expand {cabinet}"));
        }
    }
    for row in package.rows("File") {
        let key = package.cell("File", row, "File");
        let long = rules::long_name(&package.cell("File", row, "FileName"));
        let built = std::fs::read(args.release.join(&long));
        let packed = std::fs::read(cab_dir.join(&key));
        match (built, packed) {
            (Ok(b), Ok(p)) if b == p => {
                let hash = sha256_hex(&p);
                out.extend(pin_problem(&args.pinned, &long, &hash));
                println!("perfy-msi-lint: payload {long} sha256 {hash}");
            }
            (Ok(_), Ok(_)) => out.push(format!("payload {long} differs from the release build")),
            (b, p) => out.push(format!(
                "payload {long}: release {:?}, package {:?}",
                b.err().map(|e| e.to_string()),
                p.err().map(|e| e.to_string())
            )),
        }
    }
    out
}

/// C1-F07: the streams and storages of the package, read through `msi.dll` (read-only).
fn stream_problems(package: &model::Package, msi: &str) -> Vec<String> {
    let names = |table: &str| -> Result<Vec<String>, String> {
        let db = perfy_win::msi::Database::open_readonly(msi).map_err(|e| e.to_string())?;
        let t = db.table(table).map_err(|e| format!("{table}: {e}"))?;
        Ok(t.rows
            .iter()
            .filter_map(|r| r.first().map(perfy_win::msi::Field::text))
            .collect())
    };
    let cabinets = match rules::embedded_cabinets(package) {
        Ok(c) => c,
        Err(e) => return vec![e],
    };
    match (names("_Streams"), names("_Storages")) {
        (Ok(streams), Ok(storages)) => rules::streams(&streams, &storages, &cabinets),
        (Err(e), _) | (_, Err(e)) => vec![e],
    }
}

fn run(args: &Args) -> Result<Vec<String>, String> {
    let msi = args.msi.to_string_lossy().into_owned();
    let package = model::Package::load(&msi)?;
    let dll = std::fs::read(args.release.join("perfy_setup.dll"))
        .map_err(|e| format!("perfy_setup.dll: {e}"))?;
    let icon = std::fs::read(&args.icon).map_err(|e| format!("{}: {e}", args.icon.display()))?;
    let mut problems = rules::check(&package, &sha256_hex(&dll), &sha256_hex(&icon), &args.vc);
    let files: Vec<String> = package
        .rows("File")
        .iter()
        .map(|row| rules::long_name(&package.cell("File", row, "FileName")))
        .collect();
    problems.extend(unpacked_pins(&args.pinned, &files));
    problems.extend(stream_problems(&package, &msi));
    problems.extend(payload_problems(&package, &args.msi, args));
    let rendered = golden::render(&package);
    let _ = std::fs::write(args.work.join("tables.txt"), &rendered);
    if args.bless {
        std::fs::write(&args.golden, &rendered)
            .map_err(|e| format!("{}: {e}", args.golden.display()))?;
        println!("perfy-msi-lint: wrote {}", args.golden.display());
    } else {
        let expected = std::fs::read_to_string(&args.golden)
            .map_err(|e| format!("{}: {e}", args.golden.display()))?
            .replace("\r\n", "\n");
        // The texts must be equal; the diff only explains a difference (C1-F02).
        let diff = golden::diff(&expected, &rendered);
        if expected != rendered {
            problems.push(format!(
                "the tables differ from {} (review, then rerun with --bless):\n    {}",
                args.golden.display(),
                diff.join("\n    ")
            ));
        }
    }
    println!(
        "perfy-msi-lint: package code {}, {} tables",
        package.summary.package_code,
        package.tables.len()
    );
    Ok(problems)
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("perfy-msi-lint: {e}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(problems) if problems.is_empty() => {
            println!("perfy-msi-lint: ok");
            ExitCode::SUCCESS
        }
        Ok(problems) => {
            for p in &problems {
                eprintln!("perfy-msi-lint: {p}");
            }
            eprintln!("perfy-msi-lint: {} problem(s)", problems.len());
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("perfy-msi-lint: {e}");
            ExitCode::FAILURE
        }
    }
}

/// SG4-F27: the `--pinned` paths (argument form, hash comparison, a pin absent from the File table).
#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn args(extra: &[&str]) -> Result<Args, String> {
        let mut all: Vec<String> = [
            "p.msi",
            "--release",
            "r",
            "--golden",
            "g",
            "--work",
            "w",
            "--vcruntime-min",
            "1.2.3.4",
            "--vcruntime-search",
            "1.2.3.4",
            "--icon",
            "i.ico",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        all.extend(extra.iter().map(|s| (*s).to_owned()));
        parse_args(&all)
    }

    #[test]
    fn a_pin_is_a_file_name_and_a_sha256() {
        let upper = format!("PresentMon-2.5.1-x64.exe={}", HASH.to_ascii_uppercase());
        let a = args(&["--pinned", &upper]).expect("valid");
        assert_eq!(
            a.pinned,
            [("PresentMon-2.5.1-x64.exe".to_owned(), HASH.to_owned())],
            "the hash is kept in lower case"
        );
        for bad in [
            "PresentMon-2.5.1-x64.exe".to_owned(),
            format!("={HASH}"),
            format!("x.exe={}", &HASH[1..]),
            format!("x.exe={}g", &HASH[1..]),
        ] {
            assert!(args(&["--pinned", &bad]).is_err(), "{bad}");
        }
        assert!(args(&["--pinned"]).is_err(), "a value is needed");
    }

    #[test]
    fn a_packed_file_must_match_its_pin() {
        let pins = [("PresentMon-2.5.1-x64.exe".to_owned(), HASH.to_owned())];
        assert_eq!(pin_problem(&pins, "presentmon-2.5.1-x64.exe", HASH), None);
        let other = "0".repeat(64);
        assert!(
            pin_problem(&pins, "PresentMon-2.5.1-x64.exe", &other)
                .is_some_and(|p| p.contains("differs from its pin")),
        );
        assert_eq!(pin_problem(&pins, "perfy.exe", &other), None, "not pinned");
    }

    #[test]
    fn a_pin_absent_from_the_file_table_is_a_problem() {
        let pins = [("PresentMon-2.5.1-x64.exe".to_owned(), HASH.to_owned())];
        let packed = [
            "perfy.exe".to_owned(),
            "PRESENTMON-2.5.1-X64.EXE".to_owned(),
        ];
        assert!(unpacked_pins(&pins, &packed).is_empty());
        let problems = unpacked_pins(&pins, &packed[..1]);
        assert_eq!(
            problems,
            ["the pinned payload PresentMon-2.5.1-x64.exe is not in the File table"]
        );
    }
}
