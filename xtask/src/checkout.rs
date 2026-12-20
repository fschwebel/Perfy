//! Item 512 (BC-3293): `cargo xtask` acts on the repository it was built from.
//!
//! [`crate::repo_root`] is fixed when xtask is compiled (`CARGO_MANIFEST_DIR`). Cargo copies each binary it builds
//! to the target folder's profile folder (`target\x86_64-pc-windows-msvc\debug\xtask.exe`), and `cargo xtask` (an
//! alias of `cargo run --package xtask`) runs that copy. With a target folder shared between two worktrees, the copy
//! is the one of the worktree that built xtask last, and a worktree whose own build is up to date does not copy its
//! binary again: `cargo xtask check` in one worktree then gated the other, and the pre-commit hook
//! (`cargo xtask gate-stamp --check`) compared the other worktree's record with the other worktree's index.
//! [`same_checkout`] refuses to run unless the current folder lies inside the repository the binary was built from.

use std::path::Path;

/// `Ok` when `cwd` lies inside `root` (both resolved, so that case, `..` and a long or short spelling of one folder
/// compare equal); otherwise the reason and what to do.
pub fn same_checkout(root: &Path, cwd: &Path) -> Result<(), String> {
    let resolved = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if resolved(cwd).starts_with(resolved(root)) {
        return Ok(());
    }
    Err(format!(
        "this xtask was built from {} but runs in {}: the target folder is shared with that worktree, whose \
         xtask.exe Cargo runs here. Build this worktree's xtask again (change the date of xtask\\src\\main.rs, for \
         example with `touch xtask/src/main.rs`, then run the command again), and give each worktree its own target \
         folder.",
        root.display(),
        cwd.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> crate::scratch::Scratch {
        crate::scratch::Scratch::at("xtask-checkout", name)
    }

    #[test]
    fn a_folder_inside_the_repository_is_the_same_checkout() {
        let dir = scratch("inside");
        let sub = dir.join("repo").join("crates").join("perfy");
        std::fs::create_dir_all(&sub).expect("folders");
        assert_eq!(same_checkout(&dir.join("repo"), &sub), Ok(()));
        assert_eq!(same_checkout(&dir.join("repo"), &dir.join("repo")), Ok(()));
    }

    #[test]
    fn a_sibling_worktree_whose_name_extends_the_repositorys_is_refused() {
        let dir = scratch("sibling");
        let (repo, int) = (dir.join("Perfy"), dir.join("Perfy-int"));
        std::fs::create_dir_all(&repo).expect("repo");
        std::fs::create_dir_all(&int).expect("other worktree");
        let error = same_checkout(&int, &repo).expect_err("another worktree's binary is refused");
        assert!(
            error.contains("Perfy-int") && error.contains("touch xtask/src/main.rs"),
            "{error}"
        );
    }

    #[test]
    fn a_binary_built_from_a_worktree_that_was_removed_is_refused() {
        let dir = scratch("removed");
        let repo = dir.join("Perfy");
        std::fs::create_dir_all(&repo).expect("repo");
        assert!(same_checkout(&dir.join("Perfy-int"), &repo).is_err());
    }

    #[test]
    fn the_test_binary_runs_inside_the_repository_it_was_built_from() {
        let cwd = std::env::current_dir().expect("current folder");
        assert_eq!(same_checkout(&crate::repo_root(), &cwd), Ok(()));
    }
}
