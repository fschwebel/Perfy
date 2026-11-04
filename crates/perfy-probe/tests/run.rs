//! End-to-end runs of the `perfy-probe` executable (os tier: valid on any Windows 11 PC).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../src/json.rs"]
#[allow(dead_code)]
mod json;
#[path = "../src/redact.rs"]
#[allow(dead_code)]
mod redact;

use perfy_testkit::TestDir;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-probe"))
        .args(args)
        .output()
        .expect("the binary starts")
}

/// Runs the probe into a fresh folder and returns the document text.
fn probe(dir: &TestDir, extra: &[&str]) -> String {
    let out = dir.join("result.json");
    let path = out.to_str().expect("UTF-8 path");
    let mut args = vec!["--out", path, "--interval-ms", "100", "--label", "test"];
    args.extend_from_slice(extra);
    let status = run(&args);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    std::fs::read_to_string(&out).expect("result file")
}

fn assert_no_identifier(text: &str) {
    assert!(text.is_ascii());
    let lower = text.to_ascii_lowercase();
    for var in ["USERNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(var)
            && v.len() >= 6
        {
            assert!(
                !lower.contains(&v.to_ascii_lowercase()),
                "{var} appears in the output"
            );
        }
    }
    // JSON escapes backslashes, so a profile path reads `\\users\\` in the text.
    assert!(
        !lower.contains(r"\\users\\"),
        "a profile path appears in the output"
    );
    for marker in ["s-1-5-21-", "s-1-5-5-"] {
        for (i, _) in lower.match_indices(marker) {
            assert!(
                lower[i + marker.len()..].starts_with("<redacted>"),
                "an unredacted SID appears in the output"
            );
        }
    }
}

#[test]
fn baseline_run_writes_one_result_per_source_without_identifiers() {
    let dir = TestDir::new("probe-baseline");
    let text = probe(&dir, &[]);
    assert!(json::is_valid(&text), "invalid JSON");
    for source in [
        "os.version",
        "process.token",
        "pdh.processor_information",
        "pdh.memory",
        "pdh.physical_disk",
        "ntqsi.class2_performance",
        "ntqsi.class5_processes",
        "ntqsi.class80_memory_lists",
        "ntqsi.class88_process_id",
        "cpu.topology",
        "cpu.sets",
        "emi",
        "d3dkmt.enum_adapters",
        "storage.device_descriptor",
        "net.if_table2",
        "wlan.open",
        "smbios",
        "pci.link_properties",
        "power.effective_power_mode",
        "power.system_status",
        "power.battery_state",
        "power.capabilities",
        "battery.interfaces",
    ] {
        assert!(
            text.contains(&format!("\"source\": \"{source}\"")),
            "missing result for {source}"
        );
    }
    assert!(text.contains("\"phase\": \"baseline\""));
    assert!(text.contains(
        "\"source\": \"pdh.memory\",\n      \"phase\": \"baseline\",\n      \"ok\": true"
    ));
    assert!(text.contains("\"pdh_provider_free\": false"), "{text}");
    assert_no_identifier(&text);
}

/// The text of the result of `source`.
fn result_of<'a>(text: &'a str, source: &str) -> &'a str {
    text.split(&format!("\"source\": \"{source}\""))
        .nth(1)
        .and_then(|t| t.split("\"source\"").next())
        .expect("result present")
}

/// LAP-07: the power-manager results read without privileges on any Windows 11 PC, and the battery list is
/// reported with its count; no battery string (name, maker, serial number, unique ID) is read.
#[test]
fn the_power_and_battery_results_are_read_without_battery_strings() {
    let dir = TestDir::new("probe-power");
    let text = probe(&dir, &[]);
    for source in [
        "power.system_status",
        "power.battery_state",
        "power.capabilities",
    ] {
        let r = result_of(&text, source);
        assert!(r.contains("\"ok\": true"), "{source}: {r}");
    }
    let r = result_of(&text, "battery.interfaces");
    assert!(r.contains("\"count\": "), "{r}");
    for key in ["\"name\"", "\"maker\"", "\"serial", "\"unique"] {
        assert!(!r.contains(key), "{key} in {r}");
    }
}

/// This desktop has no battery and no UPS, sleeps in S3 and has no Modern Standby (laptop.md section 3).
#[test]
fn hw_this_desktop_reports_no_battery_in_the_probe() {
    let dir = TestDir::new("probe-power-hw");
    let text = probe(&dir, &[]);
    let r = result_of(&text, "battery.interfaces");
    assert!(r.contains("\"count\": 0"), "{r}");
    let r = result_of(&text, "power.battery_state");
    assert!(r.contains("\"present\": false"), "{r}");
    let r = result_of(&text, "power.capabilities");
    assert!(r.contains("\"modern_standby\": false"), "{r}");
    assert!(r.contains("\"s3\": true"), "{r}");
    let r = result_of(&text, "power.system_status");
    assert!(r.contains("\"no_system_battery\": true"), "{r}");
}

/// Regression (SG1-F15, BC-28): a privileged run (here `--drop-privileges`, as in the SYSTEM task)
/// opens no v1 Perflib object, so no provider DLL is loaded, and still reads the v2 objects.
#[test]
fn privileged_run_reads_v2_pdh_objects_only() {
    let dir = TestDir::new("probe-provider-free");
    let text = probe(&dir, &["--drop-privileges"]);
    assert!(json::is_valid(&text), "invalid JSON");
    assert!(text.contains("\"pdh_provider_free\": true"), "{text}");
    for v1 in ["pdh.memory", "pdh.paging_file", "pdh.physical_disk"] {
        let r = result_of(&text, v1);
        assert!(r.contains("\"ok\": false"), "{v1}: {r}");
        assert!(r.contains("SG1-F15"), "{v1}: {r}");
    }
    let r = result_of(&text, "pdh.processor_information");
    assert!(r.contains("\"ok\": true"), "{r}");
}

#[test]
fn mitigated_run_records_each_policy() {
    let dir = TestDir::new("probe-mitigated");
    let text = probe(&dir, &["--mitigations"]);
    assert!(json::is_valid(&text), "invalid JSON");
    assert_eq!(text.matches("\"source\": \"mitigation.").count(), 7);
    assert!(text.contains("\"phase\": \"mitigated\""));
    assert_no_identifier(&text);
}

#[test]
fn usage_errors_exit_with_code_2() {
    assert_eq!(run(&["--bogus"]).status.code(), Some(2));
    let v = run(&["--version"]);
    assert_eq!(
        String::from_utf8_lossy(&v.stdout).trim(),
        concat!("perfy-probe ", env!("CARGO_PKG_VERSION"))
    );
}

/// SG1-08: with --drop-privileges the run measures the production privilege set: the token probe sees
/// SeChangeNotifyPrivilege only, and the document lists what was removed.
#[test]
fn drop_privileges_leaves_change_notify_only() {
    let dir = TestDir::new("probe-privileges");
    let text = probe(&dir, &["--drop-privileges"]);
    assert!(json::is_valid(&text), "invalid JSON");
    assert!(text.contains("\"privileges_removed\": ["), "{text}");
    let token = text
        .split("\"source\": \"process.token\"")
        .nth(1)
        .and_then(|t| t.split("\"source\"").next())
        .expect("token result");
    let held: Vec<&str> = token
        .split('"')
        .filter(|w| w.starts_with("Se") && w.ends_with("Privilege"))
        .collect();
    assert_eq!(
        held,
        ["SeChangeNotifyPrivilege"],
        "privileges left in the token"
    );
}

/// SG1-F17: started from a console instead of the SCM, --service fails cleanly (the dispatcher cannot
/// connect) and writes nothing.
#[test]
fn service_mode_outside_the_scm_fails_without_writing() {
    let dir = TestDir::new("probe-service");
    let out = dir.join("r.json");
    let path = out.to_str().expect("UTF-8 path");
    let r = run(&["--service", "--out", path]);
    assert_eq!(
        r.status.code(),
        Some(5),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("0x00000427"),
        "error 1063"
    );
    assert!(!out.exists());
    assert_eq!(
        run(&["--service"]).status.code(),
        Some(2),
        "--service needs --out"
    );
}
