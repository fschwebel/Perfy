//! The one constructor for `git` child processes (BC-570). `git rebase --exec` and hooks export `GIT_DIR`,
//! `GIT_WORK_TREE`, `GIT_INDEX_FILE` and similar variables; a child `git` that inherits them acts on that
//! repository instead of the one it was given, so every xtask `git` call goes through [`git`].

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// A `git -C <dir>` command whose environment has no `GIT_*` variable of the parent.
pub fn git(dir: &Path) -> Command {
    command_with_env(dir, std::env::vars_os())
}

/// Same, from an explicit parent environment (the tests add a decoy `GIT_DIR`).
fn command_with_env(dir: &Path, inherited: impl Iterator<Item = (OsString, OsString)>) -> Command {
    let mut cmd = crate::progpath::command("git.exe");
    cmd.env_clear();
    for (name, value) in inherited {
        if !name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env(name, value);
        }
    }
    cmd.arg("-C").arg(dir);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(dir: &Path, args: &[&str]) {
        let ok = git(dir)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok, "git {args:?}");
    }

    fn bare_setting(dir: &Path) -> String {
        let out = git(dir)
            .args(["config", "--local", "core.bare"])
            .output()
            .expect("git runs");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// With `GIT_DIR` and `GIT_WORK_TREE` inherited from a rebase, the helper still acts on `-C <dir>` and
    /// leaves the decoy repository (the shared one in the incident) untouched.
    #[test]
    fn inherited_git_variables_do_not_redirect_the_helper() {
        let base = std::env::temp_dir().join(format!("perfy-gitcmd-{}", std::process::id()));
        let (target, decoy) = (base.join("target"), base.join("decoy"));
        for d in [&target, &decoy] {
            fs::create_dir_all(d).expect("dir");
            run(d, &["init", "--quiet"]);
        }
        let before = bare_setting(&decoy);
        let inherited = std::env::vars_os().chain([
            ("GIT_DIR".into(), decoy.join(".git").into_os_string()),
            ("GIT_WORK_TREE".into(), decoy.clone().into_os_string()),
        ]);
        let ok = command_with_env(&target, inherited)
            .args(["config", "core.bare", "true"])
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok);
        assert_eq!(
            bare_setting(&target),
            "true",
            "the requested directory is changed"
        );
        assert_eq!(
            bare_setting(&decoy),
            before,
            "the inherited GIT_DIR repository is not"
        );
        fs::remove_dir_all(&base).ok();
    }
}
