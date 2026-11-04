#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::tempdir::TestDir;

/// A System32 executable with a version resource, copied under the temporary Program Files folders.
fn system_exe() -> PathBuf {
    let root = std::env::var_os("SystemRoot").expect("SystemRoot");
    Path::new(&root).join("System32").join("cmd.exe")
}

fn version_of(path: &Path) -> FileVersion {
    pe::file_version(&std::fs::read(path).expect("read")).expect("version resource")
}

/// Writes `bytes` at `rel` under `root`, creating the folders.
fn place(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("folders");
    std::fs::write(path, bytes).expect("write");
}

fn items(facts: &Facts) -> Vec<(String, String)> {
    facts
        .items()
        .iter()
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect()
}

#[test]
fn each_vendor_gets_only_its_own_tools_absent_under_empty_folders() {
    let (a, b) = (
        TestDir::new("oemtool-empty-a"),
        TestDir::new("oemtool-empty-b"),
    );
    let roots = [a.path().to_owned(), b.path().to_owned()];
    let cases = [
        (OemVendor::Dell, vec!["oemtool.dell.dcu"]),
        (OemVendor::Hp, vec!["oemtool.hp.hpsa"]),
        (OemVendor::Lenovo, vec!["oemtool.lenovo.su"]),
    ];
    for (vendor, keys) in cases {
        let mut f = Facts::default();
        tool_items(&mut f, vendor, &roots);
        let want: Vec<(String, String)> = keys
            .iter()
            .map(|k| ((*k).to_owned(), "absent".to_owned()))
            .collect();
        assert_eq!(items(&f), want, "{vendor:?}");
    }
}

#[test]
fn a_system_of_another_maker_gets_no_oem_tool_key() {
    for maker in ["Micro-Star International Co., Ltd.", "ASUS", ""] {
        let mut f = Facts::default();
        f.put("system.manufacturer", maker);
        assert_eq!(vendor_of(&f), None, "{maker:?}");
        oem_tools(&mut f);
        assert!(
            f.items().iter().all(|i| !i.key.starts_with("oemtool.")),
            "{maker:?}: {:?}",
            items(&f)
        );
    }
    let mut f = Facts::default();
    oem_tools(&mut f);
    assert!(f.items().is_empty(), "no system.manufacturer");
}

#[test]
fn the_vendor_comes_from_the_gathered_system_manufacturer() {
    let mut f = Facts::default();
    f.put("system.manufacturer", "Dell Inc.");
    assert_eq!(vendor_of(&f), Some(OemVendor::Dell));
}

#[test]
fn a_tool_under_the_x86_folder_gives_its_file_version() {
    let (pf, x86) = (TestDir::new("oemtool-pf"), TestDir::new("oemtool-x86"));
    let exe = system_exe();
    place(
        x86.path(),
        r"Dell\CommandUpdate\dcu-cli.exe",
        &std::fs::read(&exe).expect("read"),
    );
    let found = probe_tool(&TOOLS[0], &[pf.path().to_owned(), x86.path().to_owned()]);
    assert_eq!(found, Found::Present(Some(version_of(&exe))));
}

#[test]
fn the_older_hp_folder_name_is_found_too() {
    let x86 = TestDir::new("oemtool-hp");
    let exe = system_exe();
    place(
        x86.path(),
        r"Hewlett-Packard\HP Support Framework\HPSF.exe",
        &std::fs::read(&exe).expect("read"),
    );
    let mut f = Facts::default();
    tool_items(&mut f, OemVendor::Hp, &[x86.path().to_owned()]);
    let hpsa = items(&f)
        .into_iter()
        .find(|(k, _)| k == "oemtool.hp.hpsa")
        .expect("key");
    assert_eq!(hpsa.1, version_of(&exe).to_string());
}

#[test]
fn a_file_without_a_version_resource_is_present() {
    let pf = TestDir::new("oemtool-noversion");
    place(
        pf.path(),
        r"Lenovo\System Update\tvsu.exe",
        b"MZ not a PE image",
    );
    let found = probe_tool(&TOOLS[2], &[pf.path().to_owned()]);
    assert_eq!(found, Found::Present(None));
    assert_eq!(found.text(), "present");
}

#[test]
fn a_folder_with_the_executable_name_is_not_a_tool() {
    let pf = TestDir::new("oemtool-folder");
    std::fs::create_dir_all(pf.join(r"Dell\CommandUpdate\dcu-cli.exe")).expect("folder");
    assert_eq!(
        probe_tool(&TOOLS[0], &[pf.path().to_owned()]),
        Found::Absent
    );
}

/// R14-F01: a tool reached through a junction (a vendor folder turned into a mount point) or with a second link is
/// present, but its version is not read: the version would come from a file of another's choosing.
#[test]
fn os_a_tool_behind_a_junction_or_with_a_second_link_is_not_read() {
    let exe = std::fs::read(system_exe()).expect("read");
    let real = TestDir::new("oemtool-real");
    place(real.path(), r"CommandUpdate\dcu-cli.exe", &exe);
    let pf = TestDir::new("oemtool-junction");
    let status = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(pf.join("Dell"))
        .arg(real.path())
        .stdout(std::process::Stdio::null())
        .status()
        .expect("mklink");
    assert!(status.success(), "mklink /J failed");
    assert_eq!(
        probe_tool(&TOOLS[0], &[pf.path().to_owned()]),
        Found::Present(None)
    );
    let linked = TestDir::new("oemtool-hardlink");
    std::fs::create_dir_all(linked.join(r"Dell\CommandUpdate")).expect("folders");
    std::fs::hard_link(
        real.join(r"CommandUpdate\dcu-cli.exe"),
        linked.join(r"Dell\CommandUpdate\dcu-cli.exe"),
    )
    .expect("hard link");
    assert_eq!(
        probe_tool(&TOOLS[0], &[linked.path().to_owned()]),
        Found::Present(None)
    );
}

#[test]
fn the_highest_version_wins_when_both_folders_hold_the_tool() {
    let low = Found::Present(Some(FileVersion([5, 4, 0, 0])));
    let high = Found::Present(Some(FileVersion([5, 7, 1, 0])));
    assert_eq!(low.clone().max(high.clone()), high);
    assert_eq!(high.clone().max(low), high);
    assert_eq!(Found::Present(None).max(high.clone()), high);
    assert_eq!(
        Found::Absent.max(Found::Present(None)),
        Found::Present(None)
    );
    assert_eq!(Found::Absent.max(Found::Absent), Found::Absent);
}

/// BC-2840: a folder not checked leaves the tool unknown unless another folder holds it.
#[test]
fn a_folder_not_checked_wins_over_absence_only() {
    let busy = || Found::NotChecked(NotRead::Busy);
    assert_eq!(Found::Absent.max(busy()), busy());
    assert_eq!(busy().max(Found::Absent), busy());
    assert_eq!(busy().max(Found::Present(None)), Found::Present(None));
    assert_eq!(Found::Present(None).max(busy()), Found::Present(None));
}

/// BC-2840: a path that is not a plain absolute drive path is never opened, so nothing is known of the tool.
#[test]
fn a_tool_path_that_is_not_a_drive_path_is_not_checked() {
    assert_eq!(
        probe_file(Path::new(r"Lenovo\System Update\tvsu.exe")),
        Found::NotChecked(NotRead::InvalidPath("not an absolute X:\\ path"))
    );
}

#[test]
fn service_executables_are_cut_from_quoted_and_unquoted_image_paths() {
    let cases = [
        (
            r#""C:\Program Files (x86)\Lenovo\VantageService\4.1.30.0\LenovoVantageService.exe" -run"#,
            Some(r"C:\Program Files (x86)\Lenovo\VantageService\4.1.30.0\LenovoVantageService.exe"),
        ),
        (
            r"C:\Program Files (x86)\Lenovo\VantageService\4.1.30.0\LenovoVantageService.EXE -k x",
            Some(r"C:\Program Files (x86)\Lenovo\VantageService\4.1.30.0\LenovoVantageService.EXE"),
        ),
        (r#""unterminated"#, None),
        (r#""""#, None),
        ("no executable here", None),
        ("", None),
    ];
    for (image, want) in cases {
        assert_eq!(
            service_executable(image).as_deref(),
            want,
            "image path {image:?}"
        );
    }
}

#[test]
fn the_vantage_item_reports_the_service_version_presence_or_absence() {
    let service = ServiceConfig {
        image_path: r"C:\x.exe".to_owned(),
        start_type: 2,
        kind: 0x10,
        state: 4,
    };
    let cases = [
        (Some(&service), Some(FileVersion([4, 1, 30, 0])), "4.1.30.0"),
        (Some(&service), None, "present"),
        (None, None, "absent"),
    ];
    for (svc, version, want) in cases {
        let mut f = Facts::default();
        vantage_items(&mut f, svc, version);
        assert_eq!(
            items(&f),
            [(VANTAGE_KEY.to_owned(), want.to_owned())],
            "{svc:?} {version:?}"
        );
    }
}

#[test]
fn os_program_files_folders_are_local_existing_and_distinct() {
    let roots = program_files().expect("registry");
    assert!(!roots.is_empty(), "no Program Files folder");
    for (i, r) in roots.iter().enumerate() {
        assert!(r.is_dir(), "{r:?}");
        assert!(
            roots
                .iter()
                .skip(i + 1)
                .all(|o| !o.as_os_str().eq_ignore_ascii_case(r.as_os_str())),
            "{roots:?}"
        );
    }
}

/// Holds the place of the OEM tool reads with a read that waits on `blocked` (an oplock whose holder never
/// acknowledges the break, R14-F01), so that the next OEM tool read does not run.
fn hold_the_oem_tool_read_place(blocked: std::sync::mpsc::Receiver<()>) {
    let held = crate::inventory::wait_for(
        &crate::inventory::OEM_TOOL_READS,
        std::time::Duration::from_millis(50),
        move || {
            let _ = blocked.recv();
        },
    );
    assert_eq!(held, Err(crate::inventory::Waited::TimedOut));
}

fn wait_until_the_oem_tool_read_place_is_free() {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while crate::inventory::OEM_TOOL_READS.waiting() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// BC-2840 regression test: a tool whose file read did not happen (the place of the OEM tool reads held by a read
/// still waiting) is not reported as installed. Under empty folders it was `present`; the key is now left out and
/// `oemtool.error` says that the tool was not checked.
#[test]
fn a_tool_whose_read_did_not_happen_is_not_reported_present() {
    let (a, b) = (
        TestDir::new("oemtool-busy-a"),
        TestDir::new("oemtool-busy-b"),
    );
    let roots = [a.path().to_owned(), b.path().to_owned()];
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    hold_the_oem_tool_read_place(blocked);
    let mut f = Facts::default();
    tool_items(&mut f, OemVendor::Lenovo, &roots);
    drop(release);
    wait_until_the_oem_tool_read_place_is_free();
    let mut again = Facts::default();
    tool_items(&mut again, OemVendor::Lenovo, &roots);
    assert_eq!(
        (items(&f), items(&again)),
        (
            vec![(
                "oemtool.error".to_owned(),
                "oemtool.lenovo.su: not checked, an earlier read of the same kind is still waiting"
                    .to_owned()
            )],
            vec![("oemtool.lenovo.su".to_owned(), "absent".to_owned())]
        )
    );
}
