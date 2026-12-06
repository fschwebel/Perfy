//! Verification of the service's data tree (architecture.md §4, threat model §9.3, TM-40, SG2-15): at start the
//! service verifies `C:\ProgramData\Perfy`, `data` and `logs`, and refuses to start on any mismatch (event
//! `UnsafeDirectoryAcl`). It never creates, repairs, re-ACLs or quarantines anything: a pre-created or tampered
//! root is the installer's job (quarantine and re-creation, M3b custom action).
//!
//! Each folder is opened without following reparse points (`perfy_win::fsobj::open_dir`: no junction, symbolic
//! link or mount point, final path equal to the expected one) and its descriptor is compared exactly with the
//! design's:
//!
//! - owner SYSTEM or Administrators;
//! - a protected DACL (`D:P`) whose entries equal, in order, the entries of [`root_sddl`] (the root) or
//!   [`sub_sddl`] (`data` and `logs`): the root grants the service read and traverse on itself only
//!   (`0x1200A9`), `data` and `logs` grant it modify without WRITE_DAC or WRITE_OWNER (`0x1301BF`) for the
//!   folder and what it contains. SYSTEM and Administrators have full control everywhere.
//!
//! The folders stay open (without delete sharing) while the service runs, so they cannot be renamed or replaced
//! after the check ([`VerifiedTree`]).
//!
//! Tests use a scratch tree through [`Trust::for_tests`]: the owner is the test's own user (a non-elevated
//! process cannot make Administrators the owner), the entries are the production ones. It exists only in test
//! builds and refuses to run elevated, like `PerfyAdmin`'s test root.

use crate::layout::ServicePaths;
use perfy_ipc::sddl::{ADMINISTRATORS, PERFY_SERVICE, SYSTEM};
use perfy_win::fsobj::{self, Object, ReadDescriptor};
use perfy_win::sddl::SecurityDescriptor;
use std::path::Path;

// The masks and DACLs are shared with the installer's custom action, which creates the tree
// (`perfy_model::datatree`, C2-F04). The service checks `config.toml` by policy, not exactly; tests create it
// with the shared descriptor.
use perfy_model::datatree::{self, Entry};
#[cfg(test)]
use perfy_model::datatree::{ROOT_SERVICE_MASK, SUB_SERVICE_MASK};

/// Whom the tree must belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trust {
    /// Accepted owners (SYSTEM and Administrators in production).
    pub owners: Vec<String>,
    /// The principals with full control (SYSTEM and Administrators).
    pub admins: Vec<String>,
    /// The service SID (`NT SERVICE\Perfy`).
    pub service: String,
}

impl Trust {
    /// The installed service's trust: owners and full control SYSTEM and Administrators.
    pub fn production() -> Trust {
        Trust {
            owners: vec![SYSTEM.to_owned(), ADMINISTRATORS.to_owned()],
            admins: vec![SYSTEM.to_owned(), ADMINISTRATORS.to_owned()],
            service: PERFY_SERVICE.to_owned(),
        }
    }

    /// The test seam: the current user is the owner and the admin in place of Administrators. Refused in an
    /// elevated process.
    #[cfg(test)]
    pub fn for_tests() -> Result<Trust, String> {
        let token = perfy_win::process::token_dump().map_err(|e| e.to_string())?;
        if token.elevated {
            return Err("the test trust is refused in an elevated process".to_owned());
        }
        Ok(Trust {
            owners: vec![token.user.clone()],
            admins: vec![SYSTEM.to_owned(), token.user],
            service: PERFY_SERVICE.to_owned(),
        })
    }

    /// The first accepted owner (used to create trees in tests).
    #[cfg(test)]
    fn owner(&self) -> &str {
        self.owners.first().map_or("", String::as_str)
    }
}

/// The root's descriptor with `owner`.
pub fn root_sddl(trust: &Trust, owner: &str) -> String {
    format!(
        "O:{owner}{}",
        datatree::dacl(Entry::Root, &trust.admins, &trust.service)
    )
}

/// The descriptor of `data` and `logs` with `owner`.
pub fn sub_sddl(trust: &Trust, owner: &str) -> String {
    format!(
        "O:{owner}{}",
        datatree::dacl(Entry::Sub, &trust.admins, &trust.service)
    )
}

/// The descriptor of `config.toml` the installer writes, with `owner`.
#[cfg(test)]
pub fn config_sddl(trust: &Trust, owner: &str) -> String {
    format!(
        "O:{owner}{}",
        datatree::dacl(Entry::Config, &trust.admins, &trust.service)
    )
}

/// The verified folders, held open while the service runs.
#[derive(Debug)]
pub struct VerifiedTree {
    _folders: Vec<Object>,
}

/// Why `got` differs from the descriptor `expected_sddl` (owner checked against `trust`), if it does.
pub fn mismatch(got: &ReadDescriptor, expected_sddl: &str, trust: &Trust) -> Option<String> {
    let owner = got.descriptor.owner.as_deref().unwrap_or("none");
    if !trust.owners.iter().any(|o| o == owner) {
        return Some(format!("owner {owner} is not SYSTEM or Administrators"));
    }
    if !got.protected {
        return Some("the DACL is not protected (it inherits)".to_owned());
    }
    let expected = SecurityDescriptor::from_sddl(expected_sddl)
        .ok()
        .and_then(|sd| perfy_win::secdesc::parse(sd.bytes()));
    let Some(expected) = expected else {
        return Some("the expected descriptor does not build".to_owned());
    };
    match (&got.descriptor.dacl, &expected.dacl) {
        (None, _) => Some("NULL DACL".to_owned()),
        (Some(g), Some(e)) if g == e => None,
        (Some(g), _) => Some(format!(
            "the DACL has {} entr{} that differ from the installed descriptor",
            g.len(),
            if g.len() == 1 { "y" } else { "ies" }
        )),
    }
}

fn path_text(p: &Path) -> Result<&str, String> {
    p.to_str()
        .ok_or_else(|| format!("{} is not valid Unicode", p.display()))
}

fn verify_one(path: &Path, expected_sddl: &str, trust: &Trust) -> Result<Object, String> {
    let text = path_text(path)?;
    let folder = fsobj::open_dir(text).map_err(|e| format!("{text}: {e}"))?;
    let got = folder.descriptor().map_err(|e| format!("{text}: {e}"))?;
    match mismatch(&got, expected_sddl, trust) {
        None => Ok(folder),
        Some(why) => Err(format!("{text}: {why}")),
    }
}

/// Verifies the root, `data` and `logs` of `paths` against `trust`; the error names the folder and the
/// mismatch (the `UnsafeDirectoryAcl` event).
pub fn verify(paths: &ServicePaths, trust: &Trust) -> Result<VerifiedTree, String> {
    // Any accepted owner: the owner is compared on its own, the SDDL gives the entries.
    let owner = trust.owners.first().map_or(SYSTEM, String::as_str);
    let mut folders = vec![verify_one(&paths.root, &root_sddl(trust, owner), trust)?];
    for sub in [paths.data(), paths.logs()] {
        folders.push(verify_one(&sub, &sub_sddl(trust, owner), trust)?);
    }
    Ok(VerifiedTree { _folders: folders })
}

/// Most set-aside trees the start warning names; the others are counted.
pub const MAX_SET_ASIDE_NAMED: usize = 8;

/// 487 (R475-F3): the warning the service logs at start when the installer has set a data tree aside next to its
/// root (`Perfy.quarantine-<UTC>-<hex>`, a tree that was not exactly Perfy's at an install or upgrade, so the
/// history in it is not in this store); `None` when there is none or the folder cannot be listed. Only the parent
/// folder's names are read; nothing inside a set-aside tree is opened.
pub fn set_aside_warning(paths: &ServicePaths) -> Option<String> {
    let parent = paths.root.parent()?;
    let names = std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned));
    let (found, more) = datatree::quarantine_names(names, MAX_SET_ASIDE_NAMED);
    if found.is_empty() {
        return None;
    }
    let listed: Vec<String> = found
        .iter()
        .map(|n| parent.join(n).display().to_string())
        .collect();
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    Some(format!(
        "recorded data set aside by setup, not in this store: {}{more}; setup moves a data folder aside when its \
         permissions are not exactly Perfy's; an administrator can delete it once it is no longer needed",
        listed.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    fn create(path: &Path, sddl: &str) {
        let mut sd = SecurityDescriptor::from_sddl(sddl).expect("sddl");
        fsobj::create_dir(path.to_str().expect("path"), &mut sd).expect("create");
    }

    /// A tree as the installer creates it, owned by the test user.
    fn installed(label: &str) -> (TestDir, ServicePaths, Trust) {
        let trust = Trust::for_tests().expect("not elevated");
        let dir = TestDir::new(label);
        let paths = ServicePaths {
            root: dir.join("Perfy"),
        };
        create(&paths.root, &root_sddl(&trust, trust.owner()));
        create(&paths.data(), &sub_sddl(&trust, trust.owner()));
        create(&paths.logs(), &sub_sddl(&trust, trust.owner()));
        (dir, paths, trust)
    }

    fn junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("mklink");
        assert!(status.success(), "mklink /J failed");
    }

    #[test]
    fn the_production_descriptors_are_the_design_strings() {
        let t = Trust::production();
        let svc = PERFY_SERVICE;
        assert_eq!(
            root_sddl(&t, "S-1-5-32-544"),
            format!(
                "O:S-1-5-32-544D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;;0x001200A9;;;{svc})"
            )
        );
        assert_eq!(
            sub_sddl(&t, "S-1-5-32-544"),
            format!(
                "O:S-1-5-32-544D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;OICI;0x001301BF;;;{svc})"
            )
        );
        assert_eq!(
            config_sddl(&t, "S-1-5-32-544"),
            format!(
                "O:S-1-5-32-544D:P(A;;FA;;;S-1-5-18)(A;;FA;;;S-1-5-32-544)(A;;0x00120089;;;{svc})"
            )
        );
        for text in [
            root_sddl(&t, "S-1-5-18"),
            sub_sddl(&t, "S-1-5-18"),
            config_sddl(&t, "S-1-5-18"),
        ] {
            assert!(SecurityDescriptor::from_sddl(&text).is_ok(), "{text}");
        }
    }

    #[test]
    fn an_installed_tree_verifies_and_stays_held() {
        let (_dir, paths, trust) = installed("pd-ok");
        let held = verify(&paths, &trust).expect("verified");
        let renamed = paths.root.with_file_name("Perfy-renamed");
        assert!(
            std::fs::rename(&paths.root, &renamed).is_err(),
            "the held root cannot be renamed"
        );
        drop(held);
        std::fs::rename(&paths.root, &renamed).expect("released");
    }

    /// The production trust refuses the test user's tree: its owner is neither SYSTEM nor Administrators.
    #[test]
    fn a_tree_owned_by_a_user_fails_the_production_check() {
        let (_dir, paths, _trust) = installed("pd-user-owner");
        let e = verify(&paths, &Trust::production()).expect_err("refused");
        assert!(e.contains("is not SYSTEM or Administrators"), "{e}");
    }

    /// TM-40: a pre-created root with the default inherited ACL, a missing service entry, an extra writer, or a
    /// missing sub-folder are all refused; nothing is changed.
    #[test]
    fn a_pre_created_or_altered_tree_is_refused_untouched() {
        let trust = Trust::for_tests().expect("not elevated");
        let dir = TestDir::new("pd-precreated");
        let paths = ServicePaths {
            root: dir.join("Perfy"),
        };
        std::fs::create_dir(&paths.root).expect("plain folder");
        let e = verify(&paths, &trust).expect_err("inherited");
        assert!(e.contains("not protected"), "{e}");

        let other = ServicePaths {
            root: dir.join("Perfy2"),
        };
        let owner = trust.owner().to_owned();
        let widened = root_sddl(&trust, &owner).replace(
            &format!("(A;;0x{ROOT_SERVICE_MASK:08X};;;{PERFY_SERVICE})"),
            &format!("(A;;0x{SUB_SERVICE_MASK:08X};;;{PERFY_SERVICE})"),
        );
        create(&other.root, &widened);
        let e = verify(&other, &trust).expect_err("service may write the root");
        assert!(e.contains("differ from the installed descriptor"), "{e}");

        let third = ServicePaths {
            root: dir.join("Perfy3"),
        };
        create(
            &third.root,
            &format!("{}(A;;0x00000002;;;S-1-5-11)", root_sddl(&trust, &owner)),
        );
        let e = verify(&third, &trust).expect_err("authenticated users may add files");
        assert!(e.contains("4 entries"), "{e}");

        let fourth = ServicePaths {
            root: dir.join("Perfy4"),
        };
        create(&fourth.root, &root_sddl(&trust, &owner));
        create(&fourth.data(), &sub_sddl(&trust, &owner));
        let e = verify(&fourth, &trust).expect_err("no logs folder");
        assert!(e.contains("logs"), "{e}");
        assert!(!fourth.logs().exists(), "nothing is created");
    }

    /// TM-41: a junction as the root or as `data` is refused, and so is a root reached through a junction.
    #[test]
    fn reparse_points_in_the_tree_are_refused() {
        let (dir, paths, trust) = installed("pd-junction");
        let link_root = ServicePaths {
            root: dir.join("PerfyLink"),
        };
        junction(&link_root.root, &paths.root);
        let e = verify(&link_root, &trust).expect_err("junction root");
        assert!(e.contains("reparse point"), "{e}");

        let parent = dir.join("parent-link");
        junction(&parent, dir.path());
        let through = ServicePaths {
            root: parent.join("Perfy"),
        };
        let e = verify(&through, &trust).expect_err("junction on the way");
        assert!(e.contains("resolves to"), "{e}");

        let (dir2, paths2, trust2) = installed("pd-junction-data");
        let elsewhere = dir2.join("elsewhere");
        create(&elsewhere, &sub_sddl(&trust2, trust2.owner()));
        std::fs::remove_dir(paths2.data()).expect("remove data");
        junction(&paths2.data(), &elsewhere);
        let e = verify(&paths2, &trust2).expect_err("junction data");
        assert!(e.contains("reparse point"), "{e}");
    }

    /// 487 (R475-F3): the start warning names the trees setup set aside next to the root, the newest in name order
    /// (R475b-2), and counts those past the limit; other names are not read as such, and without one there is no
    /// warning.
    #[test]
    fn the_start_warning_names_the_trees_setup_set_aside() {
        let dir = TestDir::new("pd-set-aside");
        let paths = ServicePaths {
            root: dir.join("Perfy"),
        };
        std::fs::create_dir(&paths.root).expect("root");
        std::fs::create_dir(dir.join("Perfy.quarantine-old")).expect("other");
        assert_eq!(set_aside_warning(&paths), None);
        for i in 0..(MAX_SET_ASIDE_NAMED + 2) {
            let name = format!("Perfy.quarantine-20261204T1200{i:02}Z-00000000000000aa");
            std::fs::create_dir(dir.join(&name)).expect("set aside");
        }
        let warning = set_aside_warning(&paths).expect("a warning");
        let newest = dir.join(&format!(
            "Perfy.quarantine-20261204T1200{:02}Z-00000000000000aa",
            MAX_SET_ASIDE_NAMED + 1
        ));
        assert!(warning.contains(&newest.display().to_string()), "{warning}");
        let lowest = dir.join("Perfy.quarantine-20261204T120000Z-00000000000000aa");
        assert!(
            !warning.contains(&lowest.display().to_string()),
            "{warning}"
        );
        assert!(warning.contains(" and 2 more;"), "{warning}");
        assert!(!warning.contains("quarantine-old"), "{warning}");
    }
}
