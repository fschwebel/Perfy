//! Build-time tools kept outside the repository (DD3, DEC-83): WiX Toolset 7.0.1, the NuGet `wix` .NET
//! tool package, used only by `cargo xtask msi`.
//!
//! The package lives in `%LOCALAPPDATA%\Perfy-tools\wix-7.0.1\` (the `.nupkg` and its extraction in
//! `pkg\`), never in the repository. [`verified_wix`] re-hashes every file of `pkg\` against the committed
//! list `installer/wix-7.0.1.sha256` before each use and refuses a missing, changed or additional file and
//! any reparse point, so a planted assembly next to `wix.dll` cannot be probed by the .NET host.
//! [`Wix::command`] starts `wix.dll` through the absolute `C:\Program Files\dotnet\dotnet.exe` with a
//! cleared environment (no `DOTNET_*` hook, no profiler, telemetry off), and always passes
//! `-acceptEula wix7` (the OSMF EULA v1.1 is accepted with DEC-83; nothing is written to the profile).
//!
//! WiX runs on .NET 10 (DEC-88 item 8). The package's own `wix.runtimeconfig.json` names .NET 8, which the host
//! chooses while it is installed, so [`Wix::command`] passes `installer/wix.runtimeconfig.json` instead: .NET
//! 10.0 with `LatestMinor`, which takes the newest installed 10.x and never another major version.
//! [`verified_wix`] asks the host which runtimes it sees and refuses to run WiX when none of them is .NET 10.
//!
//! `cargo xtask tools wix-fetch` repeats the one-time acquisition recorded in docs/security/tools.md:
//! System32 `curl.exe` with a generic User-Agent, the package SHA-256, both NuGet signatures (author and
//! repository certificate fingerprints) through `dotnet nuget verify --all`, extraction with System32
//! `tar.exe`, then the file list. `cargo xtask tools wix-verify` runs the per-use check alone.

use crate::sha256::{hex, sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const WIX_VERSION: &str = "7.0.1";
pub const WIX_NUPKG_URL: &str = "https://api.nuget.org/v3-flatcontainer/wix/7.0.1/wix.7.0.1.nupkg";
pub const WIX_NUPKG_NAME: &str = "wix.7.0.1.nupkg";
pub const WIX_NUPKG_SIZE: u64 = 4_586_487;
/// SHA-256 of the `.nupkg` (its SHA-512, base64, equals the nuget.org catalog `packageHash`; tools.md).
pub const WIX_NUPKG_SHA256: &str =
    "25209a1f73b20106621f11abe5e1a4e87c1d9f5c596795d246de7bb64446df17";
/// Author signature certificate (CN=FireGiant, issued 2026-10-09), SHA-256 fingerprint as printed by
/// `dotnet nuget verify`.
pub const WIX_AUTHOR_CERT_SHA256: &str =
    "3B1DB2FB5F2AA8D88962B1ADDBEFE9A740A571C3353B6F195F66B98ADBB603E2";
/// Repository countersignature certificate (CN=NuGet.org Repository by Microsoft).
pub const NUGET_REPOSITORY_CERT_SHA256: &str =
    "1F4B311D9ACC115C8DC8018B5A49E00FCE6DA8E2855F9F014CA6F34570BC482D";
/// Every file of the extracted package with its SHA-256 (`sha256sum` format, paths relative to `pkg\`).
pub const WIX_FILES: &str = include_str!("../../installer/wix-7.0.1.sha256");
/// The entry assembly, relative to `pkg\`.
pub const WIX_DLL: &str = r"tools\net8.0\any\wix.dll";

pub const DOTNET_EXE: &str = r"C:\Program Files\dotnet\dotnet.exe";
const SYSTEM32: &str = r"C:\Windows\System32";

/// The major version of .NET that WiX runs on (DEC-88 item 8): .NET 10, supported until 2028-11-14.
pub const WIX_RUNTIME_MAJOR: u32 = 10;
/// The runtime configuration WiX is started with, relative to the repository. It keeps the two
/// `configProperties` of the package's own file.
pub const WIX_RUNTIME_CONFIG: &str = r"installer\wix.runtimeconfig.json";
const RUNTIME_NAME: &str = "Microsoft.NETCore.App";
/// The only folder a runtime is accepted from (writable by administrators only).
const RUNTIME_FOLDER: &str = r"C:\Program Files\dotnet\shared\Microsoft.NETCore.App";

/// Variables that change what the .NET host loads; refused in the developer's environment (the child
/// environment is cleared in any case).
pub const DOTNET_HOOK_VARIABLES: &[&str] = &[
    "DOTNET_STARTUP_HOOKS",
    "DOTNET_ADDITIONAL_DEPS",
    "DOTNET_SHARED_STORE",
    "DOTNET_ROOT",
    "DOTNET_ROOT_X64",
    "DOTNET_ROOT(x86)",
    "DOTNET_HOST_PATH",
    "DOTNET_ROLL_FORWARD",
    "CORECLR_ENABLE_PROFILING",
    "CORECLR_PROFILER",
    "CORECLR_PROFILER_PATH",
    "CORECLR_PROFILER_PATH_64",
    "COR_ENABLE_PROFILING",
    "COR_PROFILER",
    "COR_PROFILER_PATH",
];

/// The hook variables present in `vars` (names compared without case, as Windows does).
pub fn hook_variable_problems<'a>(vars: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    vars.into_iter()
        .filter(|name| {
            DOTNET_HOOK_VARIABLES
                .iter()
                .any(|h| h.eq_ignore_ascii_case(name))
        })
        .map(|name| format!("{name} is set; unset it before running the WiX tool"))
        .collect()
}

/// Parses `<64 hex>  <relative path>` lines; paths use `/` in the file and `\` in the result.
pub fn parse_manifest(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let (hash, path) = line
            .split_once("  ")
            .ok_or_else(|| format!("line {}: expected '<sha256>  <path>'", n + 1))?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("line {}: bad SHA-256", n + 1));
        }
        if path.is_empty()
            || path.starts_with('/')
            || path.contains('\\')
            || path.contains(':')
            || path
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
        {
            return Err(format!("line {}: bad path {path:?}", n + 1));
        }
        let path = path.replace('/', "\\");
        if out.iter().any(|(p, _)| p.eq_ignore_ascii_case(&path)) {
            return Err(format!("line {}: duplicate path {path}", n + 1));
        }
        out.push((path, hash.to_ascii_lowercase()));
    }
    if out.is_empty() {
        return Err("empty manifest".to_owned());
    }
    Ok(out)
}

/// Every regular file under `root` (relative paths with `\`), refusing reparse points and anything that is
/// neither a file nor a folder.
fn walk(root: &Path, rel: &str, out: &mut Vec<String>, problems: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) => {
            problems.push(format!("cannot list {}: {e}", dir.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                problems.push(format!("cannot list {}: {e}", dir.display()));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}\\{name}")
        };
        match std::fs::symlink_metadata(entry.path()) {
            Ok(m) if is_reparse_point(&m) => problems.push(format!("{child} is a reparse point")),
            Ok(m) if m.is_dir() => walk(root, &child, out, problems),
            Ok(m) if m.is_file() => out.push(child),
            Ok(_) => problems.push(format!("{child} is not a regular file")),
            Err(e) => problems.push(format!("{child}: {e}")),
        }
    }
}

fn is_reparse_point(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Problems of the tree `root` against `expected` (relative path, SHA-256 hex): missing, changed and
/// additional files, reparse points. Empty when the tree is exactly the recorded one.
pub fn tree_problems(root: &Path, expected: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    match std::fs::symlink_metadata(root) {
        Ok(m) if is_reparse_point(&m) || !m.is_dir() => {
            return vec![format!("{} is not a plain folder", root.display())];
        }
        Ok(_) => {}
        Err(e) => return vec![format!("{}: {e}", root.display())],
    }
    let mut found = Vec::new();
    walk(root, "", &mut found, &mut problems);
    for file in &found {
        if !expected.iter().any(|(p, _)| p.eq_ignore_ascii_case(file)) {
            problems.push(format!("unexpected file {file}"));
        }
    }
    for (path, hash) in expected {
        if !found.iter().any(|f| f.eq_ignore_ascii_case(path)) {
            problems.push(format!("missing file {path}"));
            continue;
        }
        match std::fs::read(root.join(path)) {
            Ok(bytes) if hex(&sha256(&bytes)).eq_ignore_ascii_case(hash) => {}
            Ok(_) => problems.push(format!("{path}: SHA-256 differs from the recorded value")),
            Err(e) => problems.push(format!("{path}: {e}")),
        }
    }
    problems
}

/// `%LOCALAPPDATA%\Perfy-tools\wix-7.0.1`.
pub fn wix_home() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    let local = PathBuf::from(local);
    if !local.is_absolute() {
        return Err("LOCALAPPDATA is not an absolute path".to_owned());
    }
    Ok(local.join("Perfy-tools").join(format!("wix-{WIX_VERSION}")))
}

/// `dotnet.exe` with a cleared environment: only the system folders, a private temporary folder and the .NET
/// opt-outs.
fn dotnet(temp: &Path) -> Command {
    let mut cmd = Command::new(DOTNET_EXE);
    cmd.env_clear()
        .env("SystemRoot", r"C:\Windows")
        .env("windir", r"C:\Windows")
        .env("SystemDrive", "C:")
        .env("PATH", SYSTEM32)
        .env("TEMP", temp)
        .env("TMP", temp)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1");
    cmd
}

/// The runtime the host takes for [`WIX_RUNTIME_CONFIG`], from the output of `dotnet --list-runtimes`
/// (`<name> <version> [<folder>]` lines): the newest released [`WIX_RUNTIME_MAJOR`].x in [`RUNTIME_FOLDER`]. The
/// error says what to install.
pub fn wix_runtime(listing: &str) -> Result<String, String> {
    let installed: Vec<&str> = listing
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(' ')?;
            let (version, folder) = rest.split_once(' ')?;
            let folder = folder.strip_prefix('[')?.strip_suffix(']')?;
            (name == RUNTIME_NAME && folder.eq_ignore_ascii_case(RUNTIME_FOLDER)).then_some(version)
        })
        .collect();
    // A preview (`10.1.0-preview.1`) is not three plain numbers; the host takes a released version before it.
    let released = |v: &str| -> Option<(u32, u32, u32)> {
        let mut parts = v.split('.').map(|p| p.parse::<u32>().ok());
        let version = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    };
    installed
        .iter()
        .filter_map(|v| released(v))
        .filter(|v| v.0 == WIX_RUNTIME_MAJOR)
        .max()
        .map(|(major, minor, patch)| format!("{major}.{minor}.{patch}"))
        .ok_or_else(|| {
            format!(
                "WiX runs on .NET {WIX_RUNTIME_MAJOR}, which is not installed in {RUNTIME_FOLDER} (found there: {}). \
                 Install the .NET {WIX_RUNTIME_MAJOR} Runtime for x64 from \
                 https://dotnet.microsoft.com/download/dotnet/{WIX_RUNTIME_MAJOR}.0 (its installer asks for an \
                 administrator), then run this command again. WiX was not started, and nothing was built or changed",
                if installed.is_empty() {
                    "nothing".to_owned()
                } else {
                    installed.join(", ")
                }
            )
        })
}

/// Problems of the runtime configuration at `path`: a missing file, or a `.runtimeconfig.dev.json` next to it.
/// The host reads that one too, and it can name folders to load assemblies from.
pub fn runtime_config_problems(path: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    if !path.is_file() {
        problems.push(format!("{} not found", path.display()));
    }
    let dev = path.with_extension("dev.json");
    if std::fs::symlink_metadata(&dev).is_ok() {
        problems.push(format!(
            "{} exists; the .NET host would read it, so delete it before running the WiX tool",
            dev.display()
        ));
    }
    problems
}

/// The verified WiX tool, ready to run.
pub struct Wix {
    dll: PathBuf,
    runtime_config: PathBuf,
    /// The .NET runtime it runs on, for example `10.0.16`.
    pub runtime: String,
}

impl Wix {
    /// `dotnet.exe exec --runtimeconfig <file> <wix.dll> <words...> -acceptEula wix7`, with the environment of
    /// [`dotnet`].
    pub fn command(&self, words: &[&str], temp: &Path) -> Command {
        let mut cmd = dotnet(temp);
        cmd.args(["exec", "--runtimeconfig"])
            .arg(&self.runtime_config)
            .arg(&self.dll)
            .args(words)
            .args(["-acceptEula", "wix7"]);
        cmd
    }
}

/// The version the tool reports, which must name the release commit (`7.0.1+642f1a0`).
pub const WIX_REPORTED_VERSION: &str = "7.0.1+642f1a0";

impl Wix {
    /// Runs `wix --version` and checks it against [`WIX_REPORTED_VERSION`].
    pub fn version(&self) -> Result<String, String> {
        let temp = std::env::temp_dir();
        let out = self
            .command(&["--version"], &temp)
            .output()
            .map_err(|e| format!("cannot run {DOTNET_EXE}: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if out.status.success() && text == WIX_REPORTED_VERSION {
            Ok(text)
        } else {
            Err(format!(
                "wix --version reported {text:?}, expected {WIX_REPORTED_VERSION}"
            ))
        }
    }
}

/// Locates the tool and checks it (environment, `dotnet.exe`, every file, the .NET runtime it will run on);
/// called before every use.
pub fn verified_wix() -> Result<Wix, String> {
    let env_names: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    let mut problems = hook_variable_problems(env_names.iter().map(String::as_str));
    if !Path::new(DOTNET_EXE).is_file() {
        problems.push(format!("{DOTNET_EXE} not found"));
    }
    let pkg = wix_home()?.join("pkg");
    let expected = parse_manifest(WIX_FILES)?;
    problems.extend(tree_problems(&pkg, &expected));
    if !problems.is_empty() {
        return Err(format!(
            "WiX {WIX_VERSION} at {} fails verification (cargo xtask tools wix-fetch, docs/security/tools.md):\n  {}",
            pkg.display(),
            problems.join("\n  ")
        ));
    }
    let runtime_config = crate::repo_root().join(WIX_RUNTIME_CONFIG);
    let problems = runtime_config_problems(&runtime_config);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let out = dotnet(&std::env::temp_dir())
        .arg("--list-runtimes")
        .output()
        .map_err(|e| format!("cannot run {DOTNET_EXE}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{DOTNET_EXE} --list-runtimes failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(Wix {
        dll: pkg.join(WIX_DLL),
        runtime_config,
        runtime: wix_runtime(&String::from_utf8_lossy(&out.stdout))?,
    })
}

/// Problems of `dotnet nuget verify --all -v normal` output: success line and both fingerprints.
pub fn signature_problems(output: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !output.contains(&format!(
        "Successfully verified package 'wix.{WIX_VERSION}'"
    )) {
        out.push("dotnet nuget verify did not report success".to_owned());
    }
    for (what, fp) in [
        ("author (FireGiant)", WIX_AUTHOR_CERT_SHA256),
        ("repository (NuGet.org)", NUGET_REPOSITORY_CERT_SHA256),
    ] {
        if !output.contains(&format!("SHA256 hash: {fp}")) {
            out.push(format!("{what} signature certificate {fp} not reported"));
        }
    }
    out
}

fn fetch() -> Result<(), String> {
    let home = wix_home()?;
    if home.exists() {
        return Err(format!(
            "{} exists; remove it first to fetch again",
            home.display()
        ));
    }
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let part = home.join(format!("{WIX_NUPKG_NAME}.part"));
    let status = Command::new(format!(r"{SYSTEM32}\curl.exe"))
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--user-agent",
            "perfy-dev",
            "--output",
        ])
        .arg(&part)
        .arg(WIX_NUPKG_URL)
        .status()
        .map_err(|e| format!("cannot run curl.exe: {e}"))?;
    if !status.success() {
        return Err("download failed".to_owned());
    }
    let bytes = std::fs::read(&part).map_err(|e| e.to_string())?;
    let digest = hex(&sha256(&bytes));
    if bytes.len() as u64 != WIX_NUPKG_SIZE || !digest.eq_ignore_ascii_case(WIX_NUPKG_SHA256) {
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "package SHA-256 {digest} ({} bytes) differs from the recorded value",
            bytes.len()
        ));
    }
    let nupkg = home.join(WIX_NUPKG_NAME);
    std::fs::rename(&part, &nupkg).map_err(|e| e.to_string())?;
    let out = Command::new(DOTNET_EXE)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_NOLOGO", "1")
        .args(["nuget", "verify", "--all", "-v", "normal"])
        .arg(&nupkg)
        .output()
        .map_err(|e| format!("cannot run dotnet nuget verify: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let problems = signature_problems(&text);
    if !out.status.success() || !problems.is_empty() {
        return Err(format!("signature check failed: {}", problems.join("; ")));
    }
    let pkg = home.join("pkg");
    std::fs::create_dir(&pkg).map_err(|e| e.to_string())?;
    let status = Command::new(format!(r"{SYSTEM32}\tar.exe"))
        .arg("-xf")
        .arg(&nupkg)
        .arg("-C")
        .arg(&pkg)
        .status()
        .map_err(|e| format!("cannot run tar.exe: {e}"))?;
    if !status.success() {
        return Err("extraction failed".to_owned());
    }
    verified_wix().map(|_| ())
}

pub fn run(args: &[String]) -> bool {
    let result = match args.first().map(String::as_str) {
        Some("wix-verify") => verified_wix().and_then(|w| {
            let version = w.version()?;
            println!(
                "tools: WiX {version} ok, runs on .NET {} ({} files match installer/wix-{WIX_VERSION}.sha256): {}",
                w.runtime,
                parse_manifest(WIX_FILES).map_or(0, |m| m.len()),
                w.dll.display()
            );
            Ok(())
        }),
        Some("wix-fetch") => {
            fetch().map(|()| println!("tools: WiX {WIX_VERSION} fetched and verified"))
        }
        Some("presentmon-verify" | "presentmon-fetch") => crate::presentmon::run(args),
        Some("pawnio-modules-verify" | "pawnio-modules-fetch") => crate::pawnio::run(args),
        _ => Err(
            "usage: cargo xtask tools wix-verify | wix-fetch | presentmon-verify | presentmon-fetch | \
             pawnio-modules-verify | pawnio-modules-fetch"
                .to_owned(),
        ),
    };
    match result {
        Ok(()) => true,
        Err(e) => {
            eprintln!("tools: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "perfy-xtask-tools-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("scratch");
        dir
    }

    #[test]
    fn the_committed_manifest_lists_the_entry_assembly_and_the_ice_cube() {
        let m = parse_manifest(WIX_FILES).expect("manifest parses");
        assert_eq!(m.len(), 47);
        for needed in [
            WIX_DLL,
            r"tools\net8.0\any\cubes\darice.cub",
            "OSMFEULA.txt",
        ] {
            assert!(m.iter().any(|(p, _)| p == needed), "{needed}");
        }
    }

    #[test]
    fn manifest_lines_with_traversal_or_bad_hashes_are_refused() {
        let h = "a".repeat(64);
        assert!(parse_manifest(&format!("{h}  a/b.dll\n")).is_ok());
        for bad in [
            format!("{h}  ../x.dll"),
            format!("{h}  /x.dll"),
            format!("{h}  C:/x.dll"),
            format!("{h}  a\\x.dll"),
            format!("{h}  a//x.dll"),
            format!("{}  x.dll", "g".repeat(64)),
            format!("{h} x.dll"),
            format!("{h}  x.dll\n{h}  X.DLL"),
            String::new(),
        ] {
            assert!(parse_manifest(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_tree_must_match_the_list_exactly() {
        let root = scratch("tree");
        std::fs::create_dir_all(root.join("sub")).expect("sub");
        std::fs::write(root.join("sub").join("a.dll"), b"a").expect("a");
        let expected = vec![(r"sub\a.dll".to_owned(), hex(&sha256(b"a")))];
        assert!(tree_problems(&root, &expected).is_empty());

        std::fs::write(root.join("sub").join("planted.dll"), b"p").expect("planted");
        assert_eq!(tree_problems(&root, &expected).len(), 1);
        std::fs::remove_file(root.join("sub").join("planted.dll")).expect("rm");

        std::fs::write(root.join("sub").join("a.dll"), b"changed").expect("change");
        assert_eq!(tree_problems(&root, &expected).len(), 1);

        std::fs::remove_file(root.join("sub").join("a.dll")).expect("rm a");
        assert_eq!(tree_problems(&root, &expected).len(), 1);
        std::fs::remove_dir_all(&root).expect("clean");
    }

    #[test]
    fn a_junction_in_the_tree_is_refused() {
        let root = scratch("junction");
        let outside = scratch("junction-target");
        std::fs::write(outside.join("a.dll"), b"a").expect("a");
        let status = Command::new(format!(r"{SYSTEM32}\cmd.exe"))
            .args(["/d", "/c", "mklink", "/J"])
            .arg(root.join("sub"))
            .arg(&outside)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("mklink");
        assert!(status.success());
        let expected = vec![(r"sub\a.dll".to_owned(), hex(&sha256(b"a")))];
        let found = tree_problems(&root, &expected);
        assert!(
            found.iter().any(|p| p.contains("reparse point")),
            "{found:?}"
        );
        std::fs::remove_dir(root.join("sub")).expect("rm junction");
        std::fs::remove_dir_all(&root).expect("clean");
        std::fs::remove_dir_all(&outside).expect("clean");
    }

    #[test]
    fn hook_variables_are_reported_in_any_case() {
        let found =
            hook_variable_problems(["Path", "dotnet_startup_hooks", "CORECLR_PROFILER_PATH"]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(hook_variable_problems(["DOTNET_CLI_TELEMETRY_OPTOUT"]).is_empty());
    }

    #[test]
    fn signature_output_needs_both_fingerprints_and_success() {
        let ok = format!(
            "SHA256 hash: {WIX_AUTHOR_CERT_SHA256}\nSHA256 hash: {NUGET_REPOSITORY_CERT_SHA256}\nSuccessfully verified package 'wix.7.0.1'.\n"
        );
        assert!(signature_problems(&ok).is_empty());
        assert_eq!(
            signature_problems(&ok.replace(WIX_AUTHOR_CERT_SHA256, "00")).len(),
            1
        );
        assert_eq!(signature_problems("").len(), 3);
    }

    #[test]
    fn the_wix_command_clears_the_environment_and_accepts_the_eula_per_call() {
        let wix = Wix {
            dll: PathBuf::from(r"X:\t\wix.dll"),
            runtime_config: PathBuf::from(r"X:\r\wix.runtimeconfig.json"),
            runtime: "10.0.16".to_owned(),
        };
        let cmd = wix.command(&["msi", "validate"], Path::new(r"X:\tmp"));
        assert_eq!(cmd.get_program(), DOTNET_EXE);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "exec",
                "--runtimeconfig",
                r"X:\r\wix.runtimeconfig.json",
                r"X:\t\wix.dll",
                "msi",
                "validate",
                "-acceptEula",
                "wix7"
            ]
        );
        let envs: Vec<_> = cmd
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(envs.iter().all(|k| !k.starts_with("CORECLR")), "{envs:?}");
        assert!(envs.contains(&"DOTNET_CLI_TELEMETRY_OPTOUT".to_owned()));
    }

    /// `dotnet --list-runtimes` with these versions of the .NET runtime.
    fn listing(versions: &[&str]) -> String {
        versions
            .iter()
            .map(|v| format!("{RUNTIME_NAME} {v} [{RUNTIME_FOLDER}]\r\n"))
            .collect()
    }

    #[test]
    fn wix_runs_on_the_newest_released_dotnet_10() {
        let all = listing(&["8.0.34", "10.0.8", "10.0.16", "10.1.0-preview.1", "11.0.1"]);
        assert_eq!(wix_runtime(&all).as_deref(), Ok("10.0.16"));
    }

    /// Without .NET 10 the error names what was found and what to install; another major, the desktop runtime and
    /// a folder outside Program Files do not count.
    #[test]
    fn without_dotnet_10_the_error_says_what_to_install() {
        let others = listing(&["8.0.34", "11.0.1"])
            + "Microsoft.WindowsDesktop.App 10.0.16 [C:\\Program Files\\dotnet\\shared\\Microsoft.WindowsDesktop.App]\r\n"
            + "Microsoft.NETCore.App 10.0.16 [D:\\other\\shared\\Microsoft.NETCore.App]\r\n";
        let error = wix_runtime(&others).expect_err("no .NET 10");
        for part in [
            "(found there: 8.0.34, 11.0.1)",
            "Install the .NET 10 Runtime for x64",
            "nothing was built or changed",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
        let error = wix_runtime("").expect_err("nothing installed");
        assert!(error.contains("found there: nothing"), "{error}");
    }

    /// The committed configuration asks for the version [`wix_runtime`] looks for, cannot leave its major version,
    /// and keeps the two properties of the package's own file.
    #[test]
    fn the_committed_runtime_configuration_stays_on_dotnet_10() {
        let text: String = include_str!("../../installer/wix.runtimeconfig.json")
            .split_whitespace()
            .collect();
        let framework = format!(
            r#""framework":{{"name":"{RUNTIME_NAME}","version":"{WIX_RUNTIME_MAJOR}.0.0"}}"#
        );
        let properties = r#""configProperties":{"System.Reflection.Metadata.MetadataUpdater.IsSupported":false,"System.Runtime.Serialization.EnableUnsafeBinaryFormatterSerialization":false}"#;
        assert_eq!(
            text,
            format!(
                r#"{{"runtimeOptions":{{{framework},"rollForward":"LatestMinor",{properties}}}}}"#
            )
        );
    }

    #[test]
    fn a_dev_runtime_configuration_next_to_the_committed_one_is_refused() {
        let dir = scratch("runtimeconfig");
        let config = dir.join("wix.runtimeconfig.json");
        assert_eq!(runtime_config_problems(&config).len(), 1, "missing");
        std::fs::write(&config, "{}").expect("write");
        assert!(runtime_config_problems(&config).is_empty());
        std::fs::write(dir.join("wix.runtimeconfig.dev.json"), "{}").expect("write");
        assert_eq!(runtime_config_problems(&config).len(), 1, "dev file");
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
