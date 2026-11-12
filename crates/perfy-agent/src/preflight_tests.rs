//! The pure parts of the preflight report: the folder plan, the notes and the rendering of injected facts.

use super::*;

const SID: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";

fn facts(verdict: Result<(), String>, elevated: bool) -> Facts {
    Facts {
        build: Ok(26100),
        product: Ok(Product::Server),
        token: Ok(Token {
            user_sid: SID.to_owned(),
            elevated,
        }),
        folders: vec![
            Folder {
                path: r"C:\".to_owned(),
                checks: vec![Check::ServiceImage, Check::VendorLoader],
                verdict,
            },
            Folder {
                path: r"C:\Windows\System32".to_owned(),
                checks: vec![Check::VendorLoader],
                verdict: Ok(()),
            },
        ],
        libraries: vec![Library {
            vendor: "NVIDIA",
            path: r"C:\Windows\System32\nvml.dll".to_owned(),
            present: Ok(true),
        }],
        notes: Vec::new(),
    }
}

/// The 2026-11-08 Windows Server case: a volume root writable by Users fails, with the reason and the checks it
/// feeds, and the report is not ok.
#[test]
fn a_failing_folder_verdict_is_shown_with_its_reason_and_clears_ok() {
    let text = render(
        &facts(
            Err(r"C:\: S-1-5-32-545 has write rights 0x00000004".to_owned()),
            false,
        ),
        "0.1.0",
    );
    assert!(
        text.contains(
            r#"{"path":"C:\\","checks":["service image check","vendor library loader"],"verdict":"fail","detail":"C:\\: S-1-5-32-545 has write rights 0x00000004"}"#
        ),
        "{text}"
    );
    assert!(text.contains(r#""ok":false"#), "{text}");
}

/// AGENTS.md §8: a verdict naming an account SID (a user owns `D:\`, has a write entry on `C:\`) renders it as an
/// account class; the well-known SID in the same verdict stays, so the verdict remains actionable.
#[test]
fn account_sids_in_a_folder_verdict_are_replaced_and_well_known_sids_stay() {
    let mut f = facts(
        Err(format!(
            r"D:\: owner {SID} is not an administrator; s-1-12-1-11-22-33-44 and S-1-5-11 have write rights 0x00000002"
        )),
        false,
    );
    f.notes = vec![format!("note {SID}.")];
    let text = render(&f, "0.1.0");
    assert!(
        text.contains(
            r#""detail":"D:\\: owner <user account> is not an administrator; <user account> and S-1-5-11 have write rights 0x00000002""#
        ),
        "{text}"
    );
    assert!(
        text.contains(r#""notes":["note <user account>."]"#),
        "{text}"
    );
}

#[test]
fn passing_folders_make_the_report_ok() {
    let text = render(&facts(Ok(()), false), "0.1.0");
    assert!(
        text.starts_with(r#"{"schema":"perfy-preflight/1","perfy":"0.1.0","ok":true,"windows":{"build":26100,"product_type":"server"}"#),
        "{text}"
    );
}

/// An elevated token: the signer path is refused with its explanation, and the SID is not written.
#[test]
fn an_elevated_token_is_shown_without_the_signer_path_or_the_sid() {
    let text = render(&facts(Ok(()), true), "0.1.0");
    assert!(
        text.contains(
            r#""token":{"elevated":true,"account":"user","vendor_signer_path":false,"why":"an elevated process accepts vendor libraries by hash pin only"#
        ),
        "{text}"
    );
    assert!(!text.contains("S-1-5-21-"), "{text}");
}

#[test]
fn a_non_elevated_user_token_may_use_the_signer_path() {
    let text = render(&facts(Ok(()), false), "0.1.0");
    assert!(
        text.contains(
            r#""token":{"elevated":false,"account":"user","vendor_signer_path":true,"why":null}"#
        ),
        "{text}"
    );
}

#[test]
fn a_service_token_is_refused_the_signer_path_with_its_reason() {
    let mut f = facts(Ok(()), false);
    f.token = Ok(Token {
        user_sid: "S-1-5-18".to_owned(),
        elevated: false,
    });
    let text = render(&f, "0.1.0");
    assert!(
        text.contains(r#""account":"SYSTEM","vendor_signer_path":false,"why":"a SYSTEM, service"#),
        "{text}"
    );
}

/// Unreadable values are entries of their own, never a missing report.
#[test]
fn unreadable_values_become_error_entries() {
    let mut f = facts(Ok(()), false);
    f.build = Err("RtlGetVersion failed".to_owned());
    f.product = Err("VerifyVersionInfoW failed".to_owned());
    f.token = Err("OpenProcessToken failed".to_owned());
    f.libraries[0].present = Err("access denied".to_owned());
    let text = render(&f, "0.1.0");
    assert!(
        text.contains(
            r#""windows":{"build":{"error":"RtlGetVersion failed"},"product_type":{"error":"VerifyVersionInfoW failed"}},"token":{"error":"OpenProcessToken failed"}"#
        ),
        "{text}"
    );
    assert!(
        text.contains(r#""present":null,"error":"access denied""#),
        "{text}"
    );
}

#[test]
fn profile_paths_are_redacted() {
    let Ok(profile) = std::env::var("USERPROFILE") else {
        return;
    };
    let mut f = facts(Err(format!("cannot be opened: {profile}\\x")), false);
    f.folders[0].path = format!("{profile}\\Perfy");
    let text = render(&f, "0.1.0");
    assert!(text.contains(r"%USERPROFILE%\\Perfy"), "{text}");
    assert!(
        !text
            .to_ascii_lowercase()
            .contains(&profile.to_ascii_lowercase().replace('\\', "\\\\")),
        "{text}"
    );
}

/// The standard layout: each folder once, with every check it feeds, the volume root first.
#[test]
fn the_plan_walks_the_service_and_loader_ancestors_once() {
    let plan = plan(Some(r"C:\Windows\System32"), Some(r"C:\Program Files"));
    let got: Vec<(&str, Vec<&str>)> = plan
        .iter()
        .map(|p| (p.path.as_str(), p.checks.iter().map(|c| c.name()).collect()))
        .collect();
    assert_eq!(
        got,
        [
            (r"C:\", vec!["service image check", "vendor library loader"]),
            (
                r"C:\Program Files",
                vec!["service image check", "vendor library loader"]
            ),
            (
                r"C:\ProgramData",
                vec!["data folder check", "vendor library loader"]
            ),
            (r"C:\Windows\System32", vec!["vendor library loader"]),
            (r"C:\Windows", vec!["vendor library loader"]),
        ]
    );
}

/// Windows on D: (never seen, but possible): the fixed service paths on C: and the loader's on D: are all checked,
/// and the notes say the fixed paths do not follow.
#[test]
fn a_windows_volume_off_c_gets_its_own_folders_and_notes() {
    let plan = plan(Some(r"D:\Windows\System32"), Some(r"D:\Program Files\"));
    let paths: Vec<&str> = plan.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            r"C:\",
            r"D:\",
            r"C:\Program Files",
            r"C:\ProgramData",
            r"D:\Windows\System32",
            r"D:\Windows",
            r"D:\ProgramData",
            r"D:\Program Files",
        ]
    );
    let notes = notes(Some(r"D:\Windows\System32"), Some(r"D:\Program Files\"));
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].contains(r"runs only as C:\Program Files\Perfy\perfy-collector.exe"));
    assert!(notes[1].contains(r"fixed at C:\ProgramData\Perfy"));
}

#[test]
fn the_libraries_are_the_loaders_candidates() {
    let got = libraries(Some(r"C:\Windows\System32"), Some(r"C:\Program Files"));
    let paths: Vec<&str> = got.iter().map(|(_, p)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            r"C:\Windows\System32\nvml.dll",
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll",
            r"C:\Windows\System32\amdadlx64.dll",
            r"C:\Windows\System32\atiadlxx.dll",
        ]
    );
}

/// A missing folder is a failing verdict with its reason, not a crash.
#[test]
fn an_absent_folder_fails_with_its_reason() {
    let dir = std::env::temp_dir().join(format!(
        "perfy-test-preflight-absent-{}",
        std::process::id()
    ));
    let e = check_one(dir.to_str().unwrap()).expect_err("absent");
    assert!(e.starts_with("cannot be opened: "), "{e}");
}
