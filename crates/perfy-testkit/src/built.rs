//! Files cargo builds for a test run outside the test executable: other packages' binaries
//! (`perfy-collector.exe`) and examples (`examples\perfy_fake_nvml.dll`).
//!
//! Cargo puts these final artefacts in the profile folder (`target\<triple>\debug\`). The test executable sits
//! in `debug\deps\` up to Cargo 1.99 and in `debug\build\<package>\<hash>\out\` from Cargo 1.100 (its new
//! build-dir layout), so the profile folder is found by walking up from the test executable, not at a fixed
//! depth (BC-3063).

use std::path::{Path, PathBuf};

/// How many folders above the test executable are searched (`out`, `<hash>`, `<package>`, `build`, the
/// profile folder, and one spare level).
pub const MAX_DEPTH: usize = 6;

/// The file `relative` in the nearest folder above `exe` (at most [`MAX_DEPTH`] levels up) that holds it.
pub fn find_above(exe: &Path, relative: &str) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .take(MAX_DEPTH)
        .map(|dir| dir.join(relative))
        .find(|candidate| candidate.is_file())
}

/// The built file `relative` of this test run, for example `perfy-collector.exe` or
/// `examples\perfy_fake_nvml.dll`; panics with `hint` (how to build it) when it is missing.
pub fn built_artifact(relative: &str, hint: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("test executable path");
    match find_above(&exe, relative) {
        Some(path) => path,
        None => panic!(
            "{relative} is missing in the {MAX_DEPTH} folders above {}: {hint}",
            exe.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestDir;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folders");
        std::fs::write(path, b"x").expect("file");
    }

    #[test]
    fn the_profile_folder_is_found_from_the_deps_layout() {
        let dir = TestDir::new("built-deps");
        let profile = dir.join("x86_64-pc-windows-msvc").join("debug");
        touch(&profile.join("perfy-collector.exe"));
        let exe = profile.join("deps").join("report-0123456789abcdef.exe");
        assert_eq!(
            find_above(&exe, "perfy-collector.exe"),
            Some(profile.join("perfy-collector.exe"))
        );
    }

    #[test]
    fn the_profile_folder_is_found_from_the_build_dir_layout() {
        let dir = TestDir::new("built-out");
        let profile = dir.join("x86_64-pc-windows-msvc").join("debug");
        touch(&profile.join("examples").join("perfy_fake_nvml.dll"));
        let exe = profile
            .join("build")
            .join("perfy-gpu-nvidia")
            .join("f73063b84320c364")
            .join("out")
            .join("perfy_gpu_nvidia-f73063b84320c364.exe");
        assert_eq!(
            find_above(&exe, r"examples\perfy_fake_nvml.dll"),
            Some(profile.join("examples").join("perfy_fake_nvml.dll"))
        );
    }

    #[test]
    fn a_file_that_was_not_built_is_not_found() {
        let dir = TestDir::new("built-none");
        let exe = dir.join("debug").join("deps").join("t.exe");
        assert_eq!(find_above(&exe, "perfy-collector.exe"), None);
    }

    #[test]
    fn the_search_stops_after_its_depth() {
        let dir = TestDir::new("built-depth");
        touch(&dir.join("perfy-collector.exe"));
        let mut exe = dir.path().to_path_buf();
        for level in 0..MAX_DEPTH {
            exe = exe.join(format!("l{level}"));
        }
        let exe = exe.join("t.exe");
        assert_eq!(find_above(&exe, "perfy-collector.exe"), None);
        let one_lower = exe
            .parent()
            .and_then(Path::parent)
            .expect("parent")
            .join("t.exe");
        assert_eq!(
            find_above(&one_lower, "perfy-collector.exe"),
            Some(dir.join("perfy-collector.exe"))
        );
    }
}
