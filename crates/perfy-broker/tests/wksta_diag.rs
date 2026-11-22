//! `rm_probe --wksta-diag` as the current user, non-elevated (M0b.5c, BC-64): the batch-2 helper shape (C4:
//! privileges removed, in the helper job) and C2 (privileges removed, no job) reproduce the batch-2 status 87
//! without SYSTEM, because the helpers restrict their DLL search; with `wkscli.dll` preloaded from System32
//! (P2, P4) or the default search (U4) both levels return 0. Nothing elevated, no vendor code.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A fresh folder under the temporary folder, by its plain (non-verbatim) path.
fn fresh_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "perfy-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir(&dir).expect("create test folder");
    dir
}

/// The JSON object that starts at `start` (the `{`), by brace matching outside strings.
fn object_at(text: &str, start: usize) -> &str {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, b) in text.bytes().enumerate().skip(start) {
        if in_string {
            match (escaped, b) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[start..=i];
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced object at {start}")
}

/// The record of configuration `id` in the coordinator result.
fn record<'a>(text: &'a str, id: &str) -> &'a str {
    let key = format!("{{\"id\":\"{id}\"");
    let start = text
        .find(&key)
        .unwrap_or_else(|| panic!("{id} missing: {text}"));
    object_at(text, start)
}

/// The value object of `key` inside `record`.
fn field<'a>(record: &'a str, key: &str) -> &'a str {
    let k = format!("\"{key}\":{{");
    let start = record
        .find(&k)
        .unwrap_or_else(|| panic!("{key} missing: {record}"));
    object_at(record, start + k.len() - 1)
}

#[test]
fn user_restricted_helpers_reproduce_87_and_preloaded_ones_do_not() {
    let dir = fresh_dir("wksta-diag");
    let out = dir.join("wksta.json");
    let out = out.to_str().expect("UTF-8 path").to_owned();
    let run = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(["--wksta-diag", &out, "--configs", "C2,C4,P2,P4,U4"])
        .output()
        .expect("rm_probe starts");
    let text = std::fs::read_to_string(&out).expect("result file");
    let helper_files = std::fs::read_dir(&dir).expect("folder").count();
    let _ = std::fs::remove_dir_all(&dir);
    eprintln!("{text}");
    assert_eq!(run.status.code(), Some(0), "{text}");
    assert_eq!(
        helper_files, 6,
        "the result and one record per configuration"
    );
    for id in ["C2", "C4", "P2", "P4", "U4"] {
        let r = record(&text, id);
        let helper = field(r, "helper");
        assert!(r.contains("\"exit_code\":0"), "{id}: {r}");
        let token = field(helper, "token");
        assert!(
            token.contains("\"account\":\"other\""),
            "{id} runs as the user: {token}"
        );
        assert!(
            token.contains("\"privileges\":[\"SeChangeNotifyPrivilege:enabled\"]"),
            "{id} keeps SeChangeNotifyPrivilege only: {token}"
        );
        // The test process may itself be in a job (nextest): only the helper job has one active process.
        let helper_job = field(helper, "job").contains("\"active_process_limit\":1");
        assert_eq!(
            helper_job,
            id.ends_with('4'),
            "{id} job membership: {helper}"
        );
        assert!(
            helper.contains("\"netapi32_from_system32\":true"),
            "{id}: {helper}"
        );
        for level in ["level_100", "level_102"] {
            let call = field(helper, level);
            if id.starts_with('C') {
                assert!(
                    call.starts_with("{\"status\":87,\"last_error\":87,"),
                    "{id} {level}: {call}"
                );
                assert!(!call.contains("ver_major"), "{id} {level}: {call}");
            } else {
                assert!(call.starts_with("{\"status\":0,"), "{id} {level}: {call}");
                let major: u32 = call
                    .split("\"ver_major\":")
                    .nth(1)
                    .and_then(|r| r.split(',').next())
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                assert!(major >= 10, "{id} {level}: {call}");
            }
        }
        assert_eq!(
            helper.contains("\"wkscli_loaded\":true"),
            !id.starts_with('C'),
            "{id}: wkscli.dll is loaded exactly when the call works: {helper}"
        );
    }
    let coordinator = field(&text, "coordinator");
    assert!(
        coordinator.contains("\"dll_search\":\"restricted\"")
            && field(coordinator, "level_100").starts_with("{\"status\":87,"),
        "the coordinator restricted its own search too: {coordinator}"
    );
}

/// A failed DLL-search setup or an unknown configuration never reaches the call: usage errors exit 2 and
/// write nothing.
#[test]
fn user_wksta_usage_errors_exit_with_code_2() {
    let dir = fresh_dir("wksta-usage");
    let out = dir.join("wksta.json");
    let out = out.to_str().expect("UTF-8 path").to_owned();
    for args in [
        vec!["--wksta-diag", out.as_str(), "--configs", "C6"],
        vec!["--wksta-diag", out.as_str()],
        vec!["--wksta-diag", "relative.json", "--configs", "C1"],
        vec!["--wksta-helper", "C1"],
        vec!["--wksta-helper", "K-Bogus", "--out", out.as_str()],
    ] {
        let run = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
            .args(&args)
            .output()
            .expect("rm_probe starts");
        assert_eq!(run.status.code(), Some(2), "{args:?}");
    }
    let left = std::fs::read_dir(&dir).expect("folder").count();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(left, 0, "nothing written");
}

/// The literal list `$<name> = @('A', 'B')` of a PowerShell file, as IDs.
fn ps_list(text: &str, name: &str) -> Vec<String> {
    let key = format!("{name} = @(");
    let start = text.find(&key).unwrap_or_else(|| panic!("{name} missing")) + key.len();
    let end = start + text[start..].find(')').expect("closing parenthesis");
    text[start..end]
        .split(',')
        .map(|s| s.trim().trim_matches('\'').to_owned())
        .collect()
}

/// The staged lists (PerfyAdmin.psm1 and the batch-3 entry script) are the same, are accepted by rm_probe,
/// and each configuration is meant for the account of the part that runs it.
#[test]
fn user_the_staged_configuration_lists_match_the_table() {
    let admin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/admin");
    let module = std::fs::read_to_string(admin.join("PerfyAdmin.psm1")).expect("module");
    let batch = std::fs::read_to_string(admin.join("steps/m0b5c-batch.ps1")).expect("batch 3");
    for (module_name, batch_name, account) in [
        ("$script:WkstaSystemConfigs", "$SystemConfigs", "system"),
        ("$script:WkstaAdminConfigs", "$AdminConfigs", "admin"),
    ] {
        let ids = ps_list(&module, module_name);
        assert_eq!(ids, ps_list(&batch, batch_name), "{batch_name}");
        let dir = fresh_dir("wksta-lists");
        let out = dir.join("wksta.json");
        let out = out.to_str().expect("UTF-8 path").to_owned();
        let run = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
            .args(["--wksta-diag", &out, "--configs", &ids.join(",")])
            .output()
            .expect("rm_probe starts");
        let text = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(run.status.code(), Some(0), "{ids:?}");
        for id in &ids {
            let r = record(&text, id);
            assert!(
                r.contains(&format!("\"account\":\"{account}\",\"dll\":")),
                "{id} is a {account} configuration: {r}"
            );
        }
    }
}

/// The longest wait for one helper, the coordinator's own limit per helper (`HELPER_LIMIT`). A helper that has not
/// ended by then is killed, so that a loader dialog it would wait on (item 414) does not stay on the desktop.
const HELPER_WAIT: Duration = Duration::from_secs(15);

/// Runs `exe` (`rm_probe` or a copy) as the helper of configuration `id`, its record written in `dir`, with Windows'
/// default error mode (`CREATE_DEFAULT_ERROR_MODE`: nothing inherited from this process or from the shell that started
/// the tests, whose mode differs between shells; Git Bash's turns the dialogs off and hid the dialog that a gate
/// started from PowerShell met, item 414), within [`HELPER_WAIT`]; returns the record.
fn default_mode_helper_record(exe: &Path, dir: &Path, id: &str) -> String {
    let out = dir.join(format!("r-{id}.json"));
    let out = out.to_str().expect("UTF-8 path").to_owned();
    let mut child = Command::new(exe)
        .args(["--wksta-helper", id, "--out", &out])
        .creation_flags(perfy_win::errormode::CREATE_DEFAULT_ERROR_MODE)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the helper starts");
    let end = Instant::now() + HELPER_WAIT;
    let code = loop {
        if let Some(status) = child.try_wait().expect("wait for the helper") {
            break status.code();
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{id}: no exit within {HELPER_WAIT:?}: a loader dialog held the helper");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(code, Some(0), "{id}");
    std::fs::read_to_string(&out).expect("helper record")
}

/// Runs a copy of `rm_probe` in `dir` as the helper of configuration `id`; returns the record.
fn helper_copy_record(dir: &Path, id: &str) -> String {
    let exe = dir.join("rm_probe.exe");
    if !exe.exists() {
        std::fs::copy(env!("CARGO_BIN_EXE_rm_probe"), &exe).expect("copy rm_probe");
    }
    default_mode_helper_record(&exe, dir, id)
}

/// Item 414 (BC-3186): a helper started with Windows' default error mode, whatever the shell that started the tests,
/// turns the loader's dialogs off itself before anything else: its record gives `SEM_FAILCRITICALERRORS` and
/// `SEM_NOOPENFILEERRORBOX` and no other bit (not `SEM_NOGPFAULTERRORBOX`: Windows Error Reporting stays on). C4 loads
/// nothing that can fail, so this check shows no dialog without the fix either (its record then gives 0x00000000).
#[test]
fn user_a_helper_started_with_the_default_error_mode_turns_the_dialogs_off_itself() {
    let dir = fresh_dir("wksta-error-mode");
    let record = default_mode_helper_record(Path::new(env!("CARGO_BIN_EXE_rm_probe")), &dir, "C4");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(record.contains("\"error_mode\":\"0x00008001\""), "{record}");
}

/// M0b5C-F01: with a `wkscli.dll` next to the executable, U4 (default DLL search) loads that file and its
/// record says so, P4 (preloaded) uses the System32 one, and C4 (restricted) loads none. The planted file is
/// first a copy of the System32 module, then a file that is not a PE image (status 193 for U4, as measured by
/// the review). Each helper starts with Windows' default error mode within [`HELPER_WAIT`] (item 414): U4 gets
/// 193 at once next to the non-PE file only because `rm_probe` turns the loader's dialogs off itself; before that,
/// from a gate started in PowerShell, it waited on a Bad Image dialog until the test's 120 s limit.
#[test]
fn user_the_record_names_where_wkscli_came_from() {
    let root = std::env::var("SystemRoot").expect("SystemRoot");
    let system32 = std::path::Path::new(&root)
        .join("System32")
        .join("wkscli.dll");
    for planted_pe in [true, false] {
        let dir = fresh_dir("wksta-planted");
        let planted = dir.join("wkscli.dll");
        if planted_pe {
            std::fs::copy(&system32, &planted).expect("copy wkscli.dll");
        } else {
            std::fs::write(&planted, b"not a PE image").expect("plant");
        }
        let u4 = helper_copy_record(&dir, "U4");
        let p4 = helper_copy_record(&dir, "P4");
        let c4 = helper_copy_record(&dir, "C4");
        let _ = std::fs::remove_dir_all(&dir);
        let status = |r: &str| {
            field(r, "level_100")
                .split(',')
                .next()
                .unwrap_or("")
                .to_owned()
        };
        if planted_pe {
            assert!(
                r_has(&u4, "\"wkscli_source\":\"executable-folder\""),
                "{u4}"
            );
            assert_eq!(status(&u4), "{\"status\":0", "{u4}");
        } else {
            assert!(r_has(&u4, "\"wkscli_source\":\"not loaded\""), "{u4}");
            assert_eq!(status(&u4), "{\"status\":193", "{u4}");
        }
        assert!(r_has(&p4, "\"wkscli_source\":\"system32\""), "{p4}");
        assert_eq!(status(&p4), "{\"status\":0", "{p4}");
        assert!(r_has(&c4, "\"wkscli_source\":\"not loaded\""), "{c4}");
        assert_eq!(status(&c4), "{\"status\":87", "{c4}");
        for r in [&u4, &p4, &c4] {
            assert!(r_has(r, "\"netutils_source\":\"system32\""), "{r}");
        }
    }
}

fn r_has(record: &str, needle: &str) -> bool {
    record.contains(needle)
}
