//! Item 217: the helpers' copy in a scratch folder (the admin-only check is replaced by [`accept`], since a
//! scratch folder under %TEMP% is user-writable; [`refuse`] stands for a copy that fails it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(label: &str) -> Scratch {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "perfy-helper-image-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }

    fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_str().unwrap().to_owned())
            .collect();
        out.sort();
        out
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn accept(_: &mut HeldFile) -> Result<(), String> {
    Ok(())
}

fn refuse(_: &mut HeldFile) -> Result<(), String> {
    Err("not admin-only".to_owned())
}

fn any_folder(_: &str) -> Result<Option<std::fs::File>, String> {
    Ok(None)
}

fn refused_folder(_: &str) -> Result<Option<std::fs::File>, String> {
    Err("the folder is a link".to_owned())
}

const ACCEPT: Checks = Checks {
    folder: any_folder,
    file: accept,
};
const REFUSE: Checks = Checks {
    folder: any_folder,
    file: refuse,
};
const REFUSE_FOLDER: Checks = Checks {
    folder: refused_folder,
    file: accept,
};

const IMAGE: &[u8] = b"MZ the broker's image";

#[test]
fn the_copy_has_the_images_bytes_under_its_content_name() {
    let s = Scratch::new("create");
    let copy = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    assert_eq!(
        std::fs::read(copy.path()).unwrap(),
        IMAGE,
        "{}",
        copy.path()
    );
    assert_eq!(s.names(), [file_name(IMAGE)]);
}

#[test]
fn the_name_follows_the_content() {
    assert_ne!(file_name(b"one"), file_name(b"two"));
    assert_eq!(file_name(b"one"), file_name(b"one"));
    let name = file_name(IMAGE);
    assert!(
        name.starts_with("perfy-broker-") && name.ends_with(".exe") && name.len() == 33,
        "{name}"
    );
}

#[test]
fn an_identical_copy_is_kept() {
    let s = Scratch::new("keep");
    let first = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    let path = first.path().to_owned();
    drop(first);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let second = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    assert_eq!(second.path(), path);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
}

#[test]
fn a_copy_with_other_bytes_is_replaced() {
    let s = Scratch::new("replace");
    std::fs::write(s.file(&file_name(IMAGE)), b"MZ something else").unwrap();
    let copy = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    assert_eq!(std::fs::read(copy.path()).unwrap(), IMAGE);
}

#[test]
fn other_copies_and_temporary_files_are_removed_and_nothing_else() {
    let s = Scratch::new("stale");
    for name in [
        "perfy-broker-0000000000000001.exe",
        "PERFY-BROKER-0000000000000002.EXE",
        "perfy-broker-1234.tmp",
        "perfy-broker.exe",
        "notes.txt",
        "perfy-broker-.dll",
    ] {
        std::fs::write(s.file(name), b"x").unwrap();
    }
    std::fs::create_dir(s.file("perfy-broker-0000000000000003.exe")).unwrap();
    let _copy = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    let mut want = vec![
        file_name(IMAGE),
        "notes.txt".to_owned(),
        "perfy-broker-.dll".to_owned(),
        "perfy-broker-0000000000000003.exe".to_owned(),
        "perfy-broker.exe".to_owned(),
    ];
    want.sort();
    assert_eq!(s.names(), want);
}

#[test]
fn a_copy_that_fails_the_check_is_an_error_and_is_removed() {
    let s = Scratch::new("refused");
    let e = prepare(IMAGE, s.path(), REFUSE).unwrap_err();
    assert!(e.contains("not admin-only"), "{e}");
    assert!(s.names().is_empty(), "{:?}", s.names());
}

/// Security review of 217, L1: a folder that fails its check is refused before anything in it is removed or
/// written.
#[test]
fn a_folder_that_fails_its_check_is_left_untouched() {
    let s = Scratch::new("refused-folder");
    std::fs::write(s.file("perfy-broker-0000000000000001.exe"), b"x").unwrap();
    let e = prepare(IMAGE, s.path(), REFUSE_FOLDER).unwrap_err();
    assert!(e.contains("the folder is a link"), "{e}");
    assert_eq!(s.names(), ["perfy-broker-0000000000000001.exe"]);
}

#[test]
fn a_missing_folder_is_created_and_removed_with_the_last_copy() {
    let s = Scratch::new("missing");
    let folder = s.file("helpers");
    let copy = prepare(IMAGE, folder.to_str().unwrap(), ACCEPT).unwrap();
    assert!(folder.is_dir());
    assert!(release(copy));
    assert!(!folder.exists());
}

#[test]
fn a_folder_that_cannot_be_created_is_an_error() {
    let s = Scratch::new("no-parent");
    let deep = s.file("absent").join("helpers");
    let e = prepare(IMAGE, deep.to_str().unwrap(), ACCEPT).unwrap_err();
    assert!(e.contains("cannot be created"), "{e}");
}

#[test]
fn release_keeps_a_folder_that_holds_other_files() {
    let s = Scratch::new("keep-folder");
    let folder = s.file("helpers");
    let copy = prepare(IMAGE, folder.to_str().unwrap(), ACCEPT).unwrap();
    std::fs::write(folder.join("notes.txt"), b"x").unwrap();
    assert!(release(copy));
    assert!(folder.join("notes.txt").exists());
}

#[test]
fn the_held_copy_cannot_be_changed_or_deleted() {
    let s = Scratch::new("held");
    let copy = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(copy.path())
            .is_err()
    );
    assert!(std::fs::remove_file(copy.path()).is_err());
    assert!(std::fs::rename(copy.path(), s.file("moved.exe")).is_err());
    assert_eq!(std::fs::read(copy.path()).unwrap(), IMAGE);
}

#[test]
fn release_removes_the_copy() {
    let s = Scratch::new("release");
    let copy = prepare(IMAGE, s.path(), ACCEPT).unwrap();
    let path = copy.path().to_owned();
    assert!(release(copy));
    assert!(!std::path::Path::new(&path).exists());
    assert!(!s.0.exists(), "the empty folder is removed too");
}

#[test]
fn the_copy_runs_as_a_process_while_held() {
    // The helpers are created from the held copy: holding it (read sharing only) must not stop the loader from
    // mapping it. A copy of this test binary, started with `--list`, exits 0.
    let s = Scratch::new("run");
    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let copy = prepare(&me, s.path(), ACCEPT).unwrap();
    let status = std::process::Command::new(copy.path())
        .args(["--list", "--format", "terse"])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

/// BC-2942: the staged install and upgrade checks (`scripts/admin/PerfyAdmin.psm1`) find the helpers by this
/// folder and name shape; they hold the same literals, so a change here that the checks miss fails here.
#[test]
fn the_staged_checks_know_the_folder_and_the_name_of_a_copy() {
    let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
    let folder = format!("$script:PerfyHelperFolder = '{FOLDER_NAME}'");
    assert!(module.contains(&folder), "{folder}");
    let pattern =
        format!("$script:PerfyHelperCopyPattern = '\\A{PREFIX}[0-9a-f]{{16}}\\{SUFFIX}\\z'");
    assert!(module.contains(&pattern), "{pattern}");
    let name = file_name(b"any image");
    let digits = name
        .strip_prefix(PREFIX)
        .and_then(|n| n.strip_suffix(SUFFIX))
        .unwrap();
    assert_eq!(digits.len(), 16, "{name}");
    assert!(
        digits
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{name}"
    );
}
