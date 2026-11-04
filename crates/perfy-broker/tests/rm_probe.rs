//! End-to-end behaviour of `rm_probe` that needs no SDK and no elevation (SG1-F01, SG1-12).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

const H: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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

fn pins(out_key: &str, out: &str, driver: &str) -> Vec<String> {
    [
        out_key,
        out,
        "--sdk-dir",
        "C:\\Program Files\\AMD\\RyzenMasterMonitoringSDK\\bin",
        "--driver-service",
        driver,
        "--driver-sha256",
        H,
        "--device-sha256",
        H,
        "--device-version",
        "1.0.0.0",
        "--platform-sha256",
        H,
        "--platform-version",
        "1.0.0.0",
        "--signer",
        "Advanced Micro Devices, Inc.",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

/// SG1-12: without the pinned driver service the coordinator stops before any helper or vendor DLL,
/// reports DriverNotRunning (exit 4) and records the production privilege set.
#[test]
fn a_missing_driver_stops_the_probe_before_the_sdk() {
    let dir = fresh_dir("rm-probe");
    let out = dir.to_str().expect("UTF-8 path").to_owned();
    let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(pins("--out-dir", &out, "PerfyNoSuchDriver0f3a"))
        .output()
        .expect("rm_probe starts");
    let text = std::fs::read_to_string(dir.join("rm-probe.json")).expect("result file");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(status.status.code(), Some(4), "{text}");
    assert!(text.contains("\"rmsdk\":\"DriverNotRunning\""), "{text}");
    assert!(
        text.contains("\"reason\":\"the driver service does not exist\""),
        "{text}"
    );
    assert!(text.contains("\"privileges_removed\":true"), "{text}");
    assert!(
        text.contains("\"privileges\":[\"SeChangeNotifyPrivilege\"]"),
        "{text}"
    );
    assert!(!text.contains("\"helpers\""), "no helper ran: {text}");
}

/// The result file is created new: an existing one is never overwritten.
#[test]
fn an_existing_result_file_is_kept() {
    let dir = fresh_dir("rm-probe-exists");
    std::fs::write(dir.join("rm-probe.json"), b"keep").expect("plant");
    let out = dir.to_str().expect("UTF-8 path").to_owned();
    let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(pins("--out-dir", &out, "PerfyNoSuchDriver0f3a"))
        .output()
        .expect("rm_probe starts");
    let kept = std::fs::read(dir.join("rm-probe.json")).expect("file");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(status.status.code(), Some(1));
    assert_eq!(kept, b"keep");
}

#[test]
fn usage_errors_exit_with_code_2() {
    let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(["--out-dir", "relative"])
        .output()
        .expect("rm_probe starts");
    assert_eq!(status.status.code(), Some(2));
}

/// Without feature `rmsdk` (the default build), a helper never reaches the SDK: the vendor files are
/// refused first or the shim reports BuiltWithoutFeature; either way the exit code is not 0.
#[test]
fn a_helper_without_a_verified_sdk_fails_closed() {
    let dir = fresh_dir("rm-helper");
    let out = dir.join("h.json");
    let out = out.to_str().expect("UTF-8 path").to_owned();
    let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(pins("--out", &out, "PerfyNoSuchDriver0f3a"))
        .args(["--helper", "--seconds", "1"])
        .output()
        .expect("rm_probe starts");
    let text = std::fs::read_to_string(&out).expect("helper result");
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(status.status.code(), Some(0), "{text}");
    assert!(text.contains("\"com_security\":\"preset\""), "{text}");
    assert!(
        text.contains("\"load\":\"") && !text.contains("\"load\":\"verified\""),
        "the pinned hashes do not match any real file: {text}"
    );
}

/// M0b.5b: a coordinator given a variant list records it and still stops before any helper without the
/// pinned driver; no privilege beyond the listed variants' survives.
#[test]
fn a_variant_list_is_recorded_and_the_driver_check_still_comes_first() {
    let dir = fresh_dir("rm-probe-variants");
    let out = dir.to_str().expect("UTF-8 path").to_owned();
    let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(pins("--out-dir", &out, "PerfyNoSuchDriver0f3a"))
        .args([
            "--variants",
            "enabled-set,no-com-preset,base-priority,relaxed,dyncode",
        ])
        .output()
        .expect("rm_probe starts");
    let text = std::fs::read_to_string(dir.join("rm-probe.json")).expect("result file");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(status.status.code(), Some(4), "{text}");
    assert!(
        text.contains(
            "\"variants\":[\"enabled-set\",\"no-com-preset\",\"base-priority\",\"relaxed\",\"dyncode\"]"
        ),
        "{text}"
    );
    assert!(!text.contains("SeDebugPrivilege"), "{text}");
    assert!(!text.contains("\"helpers\""), "no helper ran: {text}");
}

/// M0b.5b: the no-com-preset helper leaves COM security to the SDK and still fails closed before it.
#[test]
fn a_helper_without_the_com_preset_still_fails_closed() {
    let dir = fresh_dir("rm-helper-nocom");
    let out = dir.join("h.json");
    let out = out.to_str().expect("UTF-8 path").to_owned();
    let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
        .args(pins("--out", &out, "PerfyNoSuchDriver0f3a"))
        .args(["--helper", "--seconds", "1", "--variant", "no-com-preset"])
        .output()
        .expect("rm_probe starts");
    let text = std::fs::read_to_string(&out).expect("helper result");
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(status.status.code(), Some(0), "{text}");
    assert!(text.contains("\"label\":\"no-com-preset\""), "{text}");
    assert!(
        text.contains("\"com_security\":\"none before the SDK\""),
        "{text}"
    );
    assert!(!text.contains("\"load\":\"verified\""), "{text}");
}

/// M0b.5c (BC-64): the preload variant loads the SDK's on-demand System32 modules after the DLL-search
/// restriction and before the verified load of the SDK files is attempted, and the baseline helper does
/// not; both still fail closed on unverified files.
#[test]
fn the_preload_happens_before_the_sdk_load_and_only_in_its_variant() {
    for (variant, preloads) in [("preload", true), ("enabled-set", false)] {
        let dir = fresh_dir("rm-helper-preload");
        let out = dir.join("h.json");
        let out = out.to_str().expect("UTF-8 path").to_owned();
        let status = Command::new(env!("CARGO_BIN_EXE_rm_probe"))
            .args(pins("--out", &out, "PerfyNoSuchDriver0f3a"))
            .args(["--helper", "--seconds", "1", "--variant", variant])
            .output()
            .expect("rm_probe starts");
        let text = std::fs::read_to_string(&out).expect("helper result");
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(status.status.code(), Some(0), "{text}");
        assert!(
            text.contains(&format!("\"preload\":{preloads}")),
            "{variant}: {text}"
        );
        let load = text.find("\"load\":\"").expect("a load attempt");
        assert!(!text.contains("\"load\":\"verified\""), "{text}");
        match text.find("\"preloaded\":[\"wkscli.dll\"]") {
            Some(at) => assert!(preloads && at < load, "{variant}: {text}"),
            None => assert!(!preloads, "{variant}: {text}"),
        }
    }
}
