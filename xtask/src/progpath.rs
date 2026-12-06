//! The programs xtask starts by name (`git`, `pwsh`, `powershell`, `rustc`) are found on `PATH` only (R477-F10).
//!
//! Rust std resolves a bare program name in the folder of the running executable first, then in System32 and the
//! Windows folder, then on `PATH`. xtask runs from `target\x86_64-pc-windows-msvc\debug\` and its tests from
//! `...\deps\`, where a planted `git.exe` or `pwsh.exe` would answer instead of the real one (leakcheck's identifier
//! query, the PowerShell step). Cargo and nextest also put those folders first on the `PATH` of the programs they
//! run. So [`find`] searches `PATH` itself, skipping a relative entry, the executable's own folder and every folder
//! under the target directory, and [`command`] starts the program by its full path.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A command that starts `name` (a file name with its extension, such as `git.exe`) by the full path [`find`]
/// gives. When the program is on no searched `PATH` folder, the command names a file of System32 that does not
/// exist (a user cannot create one there), so that starting it fails with "not found" instead of falling back to
/// std's search.
pub fn command(name: &str) -> Command {
    Command::new(find(name).unwrap_or_else(|| {
        PathBuf::from(r"C:\Windows\System32").join(format!("{name}.not-on-path"))
    }))
}

/// The full path of `name` in the first `PATH` folder that holds it, the folders [`skipped`] left out.
pub fn find(name: &str) -> Option<PathBuf> {
    find_in(name, &std::env::var_os("PATH")?, &skipped())
}

/// The folders whose programs are never started by name: the running executable's folder and the target
/// directory (where cargo builds xtask and its tests).
fn skipped() -> Vec<PathBuf> {
    let mut out = vec![crate::checklock::target_dir(&crate::repo_root())];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        out.push(dir);
    }
    out
}

/// `path` as a lower-case string with `\` separators and no trailing separator, for comparisons.
fn folded(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Whether `dir` is one of `skip` or inside one of them.
fn is_skipped(dir: &Path, skip: &[PathBuf]) -> bool {
    let dir = folded(dir);
    skip.iter().map(|s| folded(s)).any(|s| {
        dir == s
            || dir
                .strip_prefix(&s)
                .is_some_and(|rest| rest.starts_with('\\'))
    })
}

/// [`find`] over the `PATH` value `path_var` with the folders `skip` left out; a relative entry is left out too.
fn find_in(name: &str, path_var: &OsStr, skip: &[PathBuf]) -> Option<PathBuf> {
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute() && !is_skipped(dir, skip))
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program planted in a skipped folder (the target directory, the executable's folder) or reached through a
    /// relative `PATH` entry is never chosen; the first other folder that holds it is.
    #[test]
    fn a_program_planted_in_the_build_folders_is_never_chosen() {
        let dir = crate::scratch::Scratch::at("progpath", "planted");
        let target = dir.join("target");
        let deps = target
            .join("x86_64-pc-windows-msvc")
            .join("debug")
            .join("deps");
        let real = dir.join("tools");
        for d in [&deps, &real] {
            std::fs::create_dir_all(d).expect("create");
            std::fs::write(d.join("git.exe"), b"MZ").expect("write");
        }
        let path_var = std::env::join_paths([
            PathBuf::from("deps"),
            deps.clone(),
            target.join("x86_64-pc-windows-msvc").join("debug"),
            real.clone(),
        ])
        .expect("a PATH value");
        let skip = [PathBuf::from(target.to_string_lossy().to_uppercase())];
        assert_eq!(
            find_in("git.exe", &path_var, &skip),
            Some(real.join("git.exe"))
        );
        assert_eq!(find_in("pwsh.exe", &path_var, &skip), None);
        assert_eq!(find_in("git.exe", &path_var, &[real.clone(), target]), None);
    }

    /// On this PC: the programs the gate starts are found outside the target directory, and `git` answers.
    #[test]
    fn the_gate_programs_are_found_outside_the_build_folders() {
        let target = crate::checklock::target_dir(&crate::repo_root());
        for name in ["git.exe", "pwsh.exe", "powershell.exe", "rustc.exe"] {
            let found = find(name).unwrap_or_else(|| panic!("{name} is not on PATH"));
            assert!(
                !is_skipped(&found, std::slice::from_ref(&target)),
                "{name}: {found:?}"
            );
        }
        let out = command("git.exe")
            .arg("--version")
            .output()
            .expect("git runs");
        assert!(out.status.success());
    }

    /// A program on no `PATH` folder fails to start instead of being looked for in the executable's folder.
    #[test]
    fn a_program_on_no_path_folder_fails_to_start() {
        let started = command("perfy-no-such-program.exe").output();
        assert!(
            started
                .as_ref()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "{started:?}"
        );
    }
}
