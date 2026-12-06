//! The data tree `C:\ProgramData\Perfy` (architecture.md §4, threat model §9.3 and TM-40/TM-41, SG2-14, SG2-35).
//!
//! [`classify`] reads the root and its three entries without following reparse points and decides whether the
//! tree is Perfy's: the root and `data` and `logs` must be plain folders at their own final paths, owned by
//! SYSTEM or Administrators, with a protected DACL whose entries equal the design's exactly; `config.toml`, if
//! present, a plain file with one link, owned by SYSTEM or Administrators, writable by no one else. Anything
//! else, including a root that cannot be opened, is untrusted.
//!
//! [`ensure`] creates a missing tree with its descriptors at creation (`CreateDirectoryW` / `CreateFileW`, no
//! inheritance window), completes a trusted one, and quarantines an untrusted root: it renames that one object
//! (a junction is renamed, never its target; nothing inside is opened, re-ACLed or deleted) to
//! `Perfy.quarantine-<UTC>-<16 hex>` and creates a fresh tree; if the name is taken again before the creation
//! (`ERROR_ALREADY_EXISTS`), it quarantines again, at most three times, then fails. Each step is journaled
//! before it happens, so the rollback undoes exactly this transaction's steps ([`undo`]).
//!
//! [`purge`] deletes a trusted tree only (Rust `remove_dir_all`, which removes junctions and links without
//! following them), after renaming it aside so that a deletion failing partway never leaves a partial tree at the
//! root (R475b-4); an untrusted or unreadable root is kept and reported. The purge job applies it to the root and
//! then to every quarantine folder next to it ([`quarantine_folders`], R475-F2, R475b-2), each classified as a root
//! of its own.
//!
//! The ownership step of the plan ("takes ownership of that folder") is not needed: the rename runs through a
//! handle opened with `DELETE`, which the parent's delete-child right grants SYSTEM whatever the folder's own
//! DACL says, and leaving the owner unchanged keeps the quarantined content exactly as found.

use super::plan::{ADMINISTRATORS, SERVICE_SID, SYSTEM};
use perfy_model::datatree::{self, Entry};
use perfy_win::fsobj::{self, Inspected};
use perfy_win::sddl::SecurityDescriptor;
use perfy_win::secdesc::{self, Ace};
use std::path::{Path, PathBuf};

/// `ERROR_ALREADY_EXISTS`.
const ERROR_ALREADY_EXISTS: u32 = 183;
/// Quarantine attempts before the install fails.
pub const MAX_QUARANTINES: usize = 3;
/// The subfolders.
pub const SUBFOLDERS: [&str; 2] = ["data", "logs"];
pub const CONFIG_FILE: &str = "config.toml";

/// Whom the tree belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trust {
    /// Accepted owners (SYSTEM and Administrators).
    pub owners: Vec<String>,
    /// Principals with full control (SYSTEM and Administrators).
    pub admins: Vec<String>,
    /// The service SID.
    pub service: String,
    /// The owner written into created descriptors (`None`: the creating token's default owner, which is
    /// SYSTEM or Administrators for the installer).
    pub create_owner: Option<String>,
}

impl Trust {
    pub fn production() -> Trust {
        Trust {
            owners: vec![SYSTEM.to_owned(), ADMINISTRATORS.to_owned()],
            admins: vec![SYSTEM.to_owned(), ADMINISTRATORS.to_owned()],
            service: SERVICE_SID.to_owned(),
            create_owner: None,
        }
    }

    /// The test seam: the current user is owner and admin in place of Administrators. Refused when elevated.
    #[cfg(test)]
    pub fn for_tests() -> Result<Trust, String> {
        let token = perfy_win::process::token_dump().map_err(|e| e.to_string())?;
        if token.elevated {
            return Err("the test trust is refused in an elevated process".to_owned());
        }
        Ok(Trust {
            owners: vec![token.user.clone()],
            admins: vec![SYSTEM.to_owned(), token.user.clone()],
            service: SERVICE_SID.to_owned(),
            create_owner: Some(token.user),
        })
    }

    /// The descriptor of `entry`: the owner part, if any, then the shared DACL (`perfy_model::datatree`, the
    /// definition the collector verifies against).
    fn sddl(&self, entry: Entry) -> String {
        let owner = self
            .create_owner
            .as_deref()
            .map_or(String::new(), |o| format!("O:{o}"));
        format!(
            "{owner}{}",
            datatree::dacl(entry, &self.admins, &self.service)
        )
    }

    /// The root: admins full control (inherited), the service read and traverse on the folder only.
    pub fn root_sddl(&self) -> String {
        self.sddl(Entry::Root)
    }

    /// `data` and `logs`: admins full control, the service modify, both inherited.
    pub fn sub_sddl(&self) -> String {
        self.sddl(Entry::Sub)
    }

    /// `config.toml`: admins full control, the service read.
    pub fn config_sddl(&self) -> String {
        self.sddl(Entry::Config)
    }
}

/// What [`classify`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Absent,
    /// Perfy's tree; the entries missing from it.
    Trusted {
        missing: Vec<String>,
    },
    Untrusted(String),
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("{} is not valid Unicode", path.display()))
}

fn expected_aces(sddl: &str) -> Option<Vec<Ace>> {
    let sd = SecurityDescriptor::from_sddl(sddl).ok()?;
    secdesc::parse(sd.bytes())?.dacl
}

/// Why the folder `seen` at `path` is not one of Perfy's with the descriptor `sddl`, if it is not.
fn folder_problem(seen: &Inspected, path: &str, sddl: &str, trust: &Trust) -> Option<String> {
    if seen.is_reparse_point() {
        return Some(format!("{path} is a reparse point"));
    }
    if !seen.is_dir() {
        return Some(format!("{path} is not a folder"));
    }
    if !seen.final_path.eq_ignore_ascii_case(path) {
        return Some(format!("{path} resolves to {}", seen.final_path));
    }
    descriptor_problem(seen, path, sddl, trust)
}

fn descriptor_problem(seen: &Inspected, path: &str, sddl: &str, trust: &Trust) -> Option<String> {
    let owner = seen
        .descriptor
        .descriptor
        .owner
        .as_deref()
        .unwrap_or("none");
    if !trust.owners.iter().any(|o| o == owner) {
        return Some(format!("{path} is owned by {owner}"));
    }
    if !seen.descriptor.protected {
        return Some(format!("{path} inherits its DACL"));
    }
    match expected_aces(sddl) {
        Some(e) if seen.descriptor.descriptor.dacl.as_ref() == Some(&e) => None,
        _ => Some(format!("{path} has a DACL other than Perfy's")),
    }
}

/// Classifies the tree at `root`.
pub fn classify(root: &Path, trust: &Trust) -> State {
    let root_text = match text(root) {
        Ok(t) => t,
        Err(e) => return State::Untrusted(e),
    };
    let seen = match fsobj::inspect(root_text) {
        Ok(None) => return State::Absent,
        Ok(Some(seen)) => seen,
        Err(e) => return State::Untrusted(format!("{root_text} cannot be inspected: {e}")),
    };
    if let Some(problem) = folder_problem(&seen, root_text, &trust.root_sddl(), trust) {
        return State::Untrusted(problem);
    }
    let mut missing = Vec::new();
    for sub in SUBFOLDERS {
        let path = root.join(sub);
        let Ok(path_text) = text(&path) else {
            return State::Untrusted(format!("{} is not valid Unicode", path.display()));
        };
        match fsobj::inspect(path_text) {
            Ok(None) => missing.push(sub.to_owned()),
            Ok(Some(seen)) => {
                if let Some(p) = folder_problem(&seen, path_text, &trust.sub_sddl(), trust) {
                    return State::Untrusted(p);
                }
            }
            Err(e) => return State::Untrusted(format!("{path_text} cannot be inspected: {e}")),
        }
    }
    let config = root.join(CONFIG_FILE);
    let Ok(config_text) = text(&config) else {
        return State::Untrusted("config path is not valid Unicode".to_owned());
    };
    match fsobj::inspect(config_text) {
        Ok(None) => missing.push(CONFIG_FILE.to_owned()),
        Ok(Some(seen)) => {
            let admins: Vec<&str> = trust.admins.iter().map(String::as_str).collect();
            let problem = if seen.is_reparse_point() || seen.is_dir() {
                Some(format!("{config_text} is not a plain file"))
            } else if seen.links != 1 {
                Some(format!("{config_text} has {} links", seen.links))
            } else if !seen.final_path.eq_ignore_ascii_case(config_text) {
                Some(format!("{config_text} resolves elsewhere"))
            } else if !trust
                .owners
                .iter()
                .any(|o| seen.descriptor.descriptor.owner.as_deref() == Some(o.as_str()))
            {
                Some(format!("{config_text} has a foreign owner"))
            } else {
                // Admins may have edited the file with any editor: only the absence of a foreign writer is
                // required (the collector applies the same policy at start).
                secdesc::writable_only_by(&seen.descriptor.descriptor, &admins, false)
                    .err()
                    .map(|p| format!("{config_text}: {p}"))
            };
            if let Some(p) = problem {
                return State::Untrusted(p);
            }
        }
        Err(e) => return State::Untrusted(format!("{config_text} cannot be inspected: {e}")),
    }
    State::Trusted { missing }
}

/// Journal steps of the tree (the action prefix is added by the caller).
pub const ROOT_CREATED: &str = "root-created";
pub const ROOT_QUARANTINED: &str = "root-quarantined";
pub const ENTRY_CREATED: &str = "entry-created";

/// Creates one entry of a trusted root.
fn create_entry(root: &Path, entry: &str, trust: &Trust) -> Result<(), String> {
    let path = root.join(entry);
    let path_text = text(&path)?;
    if entry == CONFIG_FILE {
        let mut sd =
            SecurityDescriptor::from_sddl(&trust.config_sddl()).map_err(|e| e.to_string())?;
        let body = perfy_model::config::Config::default().to_toml();
        fsobj::create_file(path_text, &mut sd, body.as_bytes())
            .map_err(|e| format!("{path_text}: {e}"))
    } else {
        let mut sd = SecurityDescriptor::from_sddl(&trust.sub_sddl()).map_err(|e| e.to_string())?;
        fsobj::create_dir(path_text, &mut sd).map_err(|e| format!("{path_text}: {e}"))
    }
}

/// The quarantine name for `stamp` (UTC `yyyymmddThhmmssZ`) and `random` (16 hex digits); the name rule is
/// `perfy_model::datatree::is_quarantine_name`, one definition with the collector and the window (487).
pub fn quarantine_name(stamp: &str, random: &str) -> String {
    format!("{}{stamp}-{random}", datatree::QUARANTINE_PREFIX)
}

/// The quarantine folders next to `root` (the names `datatree::is_quarantine_name` accepts), every one of them, in
/// the order the parent folder lists them, read while it is listed: nothing is collected, so a folder full of names
/// costs no memory. Nothing is opened but the parent folder's listing: each one is classified as a root of its own
/// before anything is deleted ([`purge`]).
///
/// R475b-2: before, the 64 lowest names were examined and the others counted, so 64 folders named
/// `Perfy.quarantine-19700101T000000Z-<hex>`, which anyone may create in `C:\ProgramData`, kept Perfy's own
/// set-aside tree out of every purge.
pub fn quarantine_folders(root: &Path) -> Result<impl Iterator<Item = PathBuf>, String> {
    let parent = root
        .parent()
        .ok_or_else(|| format!("{} has no parent", root.display()))?
        .to_path_buf();
    let entries = std::fs::read_dir(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    Ok(entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| datatree::is_quarantine_name(n))
        .map(move |n| parent.join(n)))
}

/// Inputs of [`ensure`] that tests replace: the UTC stamp and the random suffix of quarantine names.
pub trait Names {
    fn utc_stamp(&self) -> String;
    fn random_hex16(&self) -> String;
}

/// Makes `root` a complete, trusted tree. `journal` records each step before it happens; `log` reports.
pub fn ensure(
    root: &Path,
    trust: &Trust,
    names: &dyn Names,
    journal: &mut dyn FnMut(&str) -> Result<(), String>,
    log: &dyn Fn(&str),
) -> Result<(), String> {
    let root_text = text(root)?.to_owned();
    let parent = root
        .parent()
        .ok_or_else(|| format!("{root_text} has no parent"))?
        .to_path_buf();
    let mut quarantines = 0usize;
    loop {
        match classify(root, trust) {
            State::Trusted { missing } => {
                for entry in missing {
                    journal(&format!("{ENTRY_CREATED}:{entry}"))?;
                    create_entry(root, &entry, trust)?;
                    log(&format!("created {root_text}\\{entry}"));
                }
                // Read back: the tree must now be complete and trusted.
                return match classify(root, trust) {
                    State::Trusted { missing } if missing.is_empty() => Ok(()),
                    other => Err(format!("{root_text} after creation: {other:?}")),
                };
            }
            State::Absent => {
                journal(ROOT_CREATED)?;
                let mut sd =
                    SecurityDescriptor::from_sddl(&trust.root_sddl()).map_err(|e| e.to_string())?;
                match fsobj::create_dir(&root_text, &mut sd) {
                    Ok(()) => log(&format!("created {root_text}")),
                    Err(e) if e.code().map(|(_, c)| c) == Some(ERROR_ALREADY_EXISTS) => {
                        log(&format!("{root_text} appeared before its creation"));
                    }
                    Err(e) => return Err(format!("{root_text}: {e}")),
                }
            }
            State::Untrusted(why) => {
                if quarantines >= MAX_QUARANTINES {
                    return Err(format!(
                        "{root_text} is still untrusted after {MAX_QUARANTINES} quarantines: {why}"
                    ));
                }
                quarantines += 1;
                let name = quarantine_name(&names.utc_stamp(), &names.random_hex16());
                let target = parent.join(&name);
                journal(&format!("{ROOT_QUARANTINED}:{name}"))?;
                fsobj::rename_no_follow(&root_text, text(&target)?)
                    .map_err(|e| format!("quarantine of {root_text} ({why}): {e}"))?;
                log(&format!("quarantined {root_text} as {name}: {why}"));
            }
        }
    }
}

/// 485 (R475-F6): sets the tree at `root` aside, as a quarantine does, when the setup page's Start empty was chosen
/// on a first install over the data an earlier installation left: the root is renamed `Perfy.quarantine-<UTC>-<16
/// hex>` through a handle that follows no link, untouched and unopened, the step journaled first so that the rollback
/// renames it back ([`undo`]). Returns the new name, or `None` when there is no tree. [`ensure`] then creates a fresh
/// one.
pub fn set_aside(
    root: &Path,
    names: &dyn Names,
    journal: &mut dyn FnMut(&str) -> Result<(), String>,
    log: &dyn Fn(&str),
) -> Result<Option<String>, String> {
    let root_text = text(root)?;
    match fsobj::inspect(root_text) {
        Ok(None) => return Ok(None),
        Ok(Some(_)) => {}
        Err(e) => return Err(format!("{root_text} cannot be inspected: {e}")),
    }
    let parent = root
        .parent()
        .ok_or_else(|| format!("{root_text} has no parent"))?;
    let name = quarantine_name(&names.utc_stamp(), &names.random_hex16());
    let target = parent.join(&name);
    journal(&format!("{ROOT_QUARANTINED}:{name}"))?;
    fsobj::rename_no_follow(root_text, text(&target)?)
        .map_err(|e| format!("setting {root_text} aside: {e}"))?;
    log(&format!(
        "set {root_text} aside as {name}: Start empty was chosen; it is kept, untouched"
    ));
    Ok(Some(name))
}

/// Undoes one journaled tree step (the journal is read in reverse order by the caller). Never fails the
/// rollback: what cannot be undone safely is left and reported.
///
/// A set-aside tree is put back only when it is `first_set_aside`, the first one the transaction journaled: the tree
/// it found at the root (R475b-5). A later quarantine holds what took the root's place after that (a folder planted
/// at the root before the fresh tree was made) and stays where it is; whatever is at the root when the first one is
/// put back is moved aside first, under a new quarantine name, untouched. Before, every quarantine was renamed back
/// while the root was free, newest first, so a planted folder took the root and the tree found at install stayed
/// aside.
pub fn undo(
    root: &Path,
    trust: &Trust,
    names: &dyn Names,
    step: &str,
    first_set_aside: Option<&str>,
    log: &dyn Fn(&str),
) {
    let Ok(root_text) = text(root) else {
        return;
    };
    if let Some(entry) = step.strip_prefix(&format!("{ENTRY_CREATED}:")) {
        if !matches!(classify(root, trust), State::Trusted { .. }) {
            log(&format!(
                "rollback keeps {root_text}\\{entry}: the root is not trusted"
            ));
            return;
        }
        let path = root.join(entry);
        let result = if entry == CONFIG_FILE {
            std::fs::remove_file(&path)
        } else if SUBFOLDERS.contains(&entry) {
            std::fs::remove_dir_all(&path)
        } else {
            return;
        };
        match result {
            Ok(()) => log(&format!("rollback removed {}", path.display())),
            Err(e) => log(&format!("rollback keeps {}: {e}", path.display())),
        }
    } else if step == ROOT_CREATED {
        match purge(root, trust, names) {
            Ok(Purged::Deleted) => log(&format!("rollback removed {root_text}")),
            Ok(Purged::Leftover { name, why }) => log(&format!(
                "rollback removed {root_text}; part of it could not be deleted ({why}) and is kept as {name}"
            )),
            Ok(Purged::Absent) => {}
            Err(e) => log(&format!("rollback keeps {root_text}: {e}")),
        }
    } else if let Some(name) = step.strip_prefix(&format!("{ROOT_QUARANTINED}:")) {
        let Some(parent) = root.parent() else {
            return;
        };
        if !datatree::is_quarantine_name(name) {
            log(&format!("rollback keeps {name:?}: not a quarantine name"));
            return;
        }
        if first_set_aside != Some(name) {
            log(&format!(
                "rollback keeps {name}: only the first tree set aside, the one found at {root_text}, is put back"
            ));
            return;
        }
        let held = parent.join(name);
        let occupant = match classify(root, trust) {
            State::Absent => None,
            State::Trusted { .. } => Some("a tree of Perfy's".to_owned()),
            State::Untrusted(why) => Some(why),
        };
        if let Some(what) = occupant {
            let aside = quarantine_name(&names.utc_stamp(), &names.random_hex16());
            match text(&parent.join(&aside))
                .and_then(|a| fsobj::rename_no_follow(root_text, a).map_err(|e| e.to_string()))
            {
                Ok(()) => log(&format!(
                    "rollback moved {root_text} aside as {aside} ({what}) to put {name} back"
                )),
                Err(e) => {
                    log(&format!(
                        "rollback keeps {name}: {root_text} exists and could not be moved aside: {e}"
                    ));
                    return;
                }
            }
        }
        match text(&held)
            .and_then(|h| fsobj::rename_no_follow(h, root_text).map_err(|e| e.to_string()))
        {
            Ok(()) => log(&format!("rollback renamed {name} back to {root_text}")),
            Err(e) => log(&format!("rollback keeps {name}: {e}")),
        }
    }
}

/// What [`purge`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purged {
    /// There was no tree.
    Absent,
    /// The tree was deleted.
    Deleted,
    /// The tree was renamed aside, and its deletion failed partway: what is left is kept under `name`, a quarantine
    /// folder next to the root that the next purge examines.
    Leftover { name: String, why: String },
}

/// Deletes the tree at `root` when it is trusted; `Err` when it is kept whole (with why).
///
/// R475b-4: the trusted tree is first renamed aside, under a quarantine name next to it, through a handle that
/// follows no link: that rename fails with nothing deleted (a file in the tree in use, for instance), and only
/// then is the renamed tree deleted. A deletion that fails partway leaves the rest under that name
/// ([`Purged::Leftover`]) and the root absent. Before, `remove_dir_all` ran on the root itself: a failure partway
/// failed the commit with the root partly deleted, and the rollback then restored Perfy over a tree that the
/// collector refuses.
pub fn purge(root: &Path, trust: &Trust, names: &dyn Names) -> Result<Purged, String> {
    match classify(root, trust) {
        State::Absent => Ok(Purged::Absent),
        State::Untrusted(why) => Err(format!("not deleted: {why}")),
        State::Trusted { .. } => {
            let root_text = text(root)?;
            let parent = root
                .parent()
                .ok_or_else(|| format!("{root_text} has no parent"))?;
            let name = quarantine_name(&names.utc_stamp(), &names.random_hex16());
            let aside = parent.join(&name);
            fsobj::rename_no_follow(root_text, text(&aside)?).map_err(|e| {
                format!("{root_text} could not be renamed aside for its deletion: {e}")
            })?;
            match std::fs::remove_dir_all(&aside) {
                Ok(()) => Ok(Purged::Deleted),
                Err(e) => Ok(Purged::Leftover {
                    name,
                    why: e.to_string(),
                }),
            }
        }
    }
}

/// Deletes the quarantine folder `folder` in place when it passes the tree's checks: `Ok(true)` deleted, `Ok(false)`
/// absent, `Err` kept (with why). It already has a quarantine name, so a deletion that fails partway leaves the rest
/// under that name, for the next purge.
pub fn purge_in_place(folder: &Path, trust: &Trust) -> Result<bool, String> {
    match classify(folder, trust) {
        State::Absent => Ok(false),
        State::Untrusted(why) => Err(format!("not deleted: {why}")),
        State::Trusted { .. } => std::fs::remove_dir_all(folder)
            .map(|()| true)
            .map_err(|e| format!("{}: {e}", folder.display())),
    }
}

/// UTC `yyyymmddThhmmssZ` of `secs` since the Unix epoch.
pub fn utc_stamp(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The production [`Names`]: the system clock and 64 bits from the OS random generator (std's hasher keys
/// come from `ProcessPrng`).
pub struct SystemNames;

impl Names for SystemNames {
    fn utc_stamp(&self) -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        utc_stamp(secs)
    }

    fn random_hex16(&self) -> String {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(0x5045_5246_5951_5541);
        format!("{:016x}", h.finish())
    }
}

/// The root of the production tree.
pub fn production_root() -> PathBuf {
    PathBuf::from(super::plan::PROGRAMDATA_ROOT)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// Regression (C2-F04, BC-72): the descriptors the custom action creates are the shared definition the
    /// collector verifies against (`perfy_model::datatree`), with no owner part in production (the token's
    /// default, SYSTEM or Administrators), and they are the design strings.
    #[test]
    fn the_production_descriptors_are_the_shared_definition() {
        let trust = Trust::production();
        let admins = [SYSTEM.to_owned(), ADMINISTRATORS.to_owned()];
        for (got, entry) in [
            (trust.root_sddl(), Entry::Root),
            (trust.sub_sddl(), Entry::Sub),
            (trust.config_sddl(), Entry::Config),
        ] {
            assert_eq!(got, datatree::dacl(entry, &admins, SERVICE_SID));
            assert!(SecurityDescriptor::from_sddl(&got).is_ok(), "{got}");
        }
        assert_eq!(
            trust.root_sddl(),
            format!(
                "D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;;0x001200A9;;;{SERVICE_SID})"
            )
        );
    }
}
