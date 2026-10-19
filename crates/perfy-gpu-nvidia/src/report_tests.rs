use super::*;
use crate::fake::{CURRENT, Fake};
use crate::monitor::Unavailable;
use perfy_model::status::ReasonCode;
use perfy_win::pci::Location;

const ONE_GPU: &str = "
devices = 1
driver = 576.02
d0.name = NVIDIA GeForce RTX 4070 \u{2122}
d0.pci = 0000:01:00.0
d0.temp = 45
d0.power_mw = !3
d0.reasons = 0x24
d0.pstate = 32
";

fn devices() -> Vec<(String, Location)> {
    vec![(
        "PCI\\VEN_10DE&DEV_2786&SUBSYS_51611462&REV_A1\\4&2D78AB8F&0&0008".to_owned(),
        Location {
            bus: 1,
            device: 0,
            function: 0,
        },
    )]
}

#[test]
fn strings_are_ascii_json() {
    assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    assert_eq!(quote("RTX\u{2122}\n"), "\"RTX\\u2122\\u000a\"");
    assert_eq!(quote("\u{1F600}"), "\"\\ud83d\\ude00\"");
}

#[test]
fn the_instance_part_of_a_pnp_id_is_left_out() {
    assert_eq!(
        hardware_id("PCI\\VEN_10DE&DEV_2786&SUBSYS_51611462&REV_A1\\4&2D78AB8F&0&0008"),
        "PCI\\VEN_10DE&DEV_2786&SUBSYS_51611462&REV_A1"
    );
    assert_eq!(hardware_id("PCI\\VEN_10DE"), "PCI\\VEN_10DE");
}

/// The report of a session lists the library, the resolved symbols and every field of every GPU, as a value or
/// the NVML code, without the PnP instance part.
#[test]
fn a_session_report_lists_every_field_and_no_instance_id() {
    let fake = Fake::new(CURRENT, ONE_GPU);
    let monitor = fake.open().unwrap();
    let gpus = monitor.gpus_with(&devices());
    let report = of_session(&monitor, &gpus, "0.1.0-test");
    assert!(report.is_ascii());
    assert!(report.starts_with(
        "{\"schema\":\"perfy-nvml-probe/1\",\"perfy\":\"0.1.0-test\",\"opened\":true"
    ));
    assert!(report.contains("\"driver_version\":\"576.02\""));
    assert!(report.contains("\"nvmlInit_v2\":\"nvmlInit_v2\""));
    assert!(report.contains("\"name\":\"NVIDIA GeForce RTX 4070 \\u2122\""));
    assert!(report.contains("\"pci_bus\":\"0000:01:00.0\""));
    assert!(report.contains("\"hardware_id\":\"PCI\\\\VEN_10DE&DEV_2786&SUBSYS_51611462&REV_A1\""));
    assert!(!report.contains("2D78AB8F"), "no instance part");
    assert!(report.contains("\"temperature_c\":{\"raw\":45,\"si\":45,\"call_us\":"));
    assert!(report.contains(
        "\"power_w\":{\"error\":\"NOT_SUPPORTED\",\"reason\":\"NotSupported\",\"call_us\":"
    ));
    assert!(report.contains("\"clock_event_reasons\":{\"raw\":36,\"si\":36,\"call_us\":"));
    assert!(report.contains("\"performance_state\":{\"raw\":32,\"si\":null,\"call_us\":"));
    assert!(report.contains(",\"names\":[\"sw_power_cap\",\"sw_thermal_slowdown\"]}"));
    assert!(report.contains("\"modules_after_init\":[{\"folder\":"));
    for f in Field::ALL {
        assert!(report.contains(&format!("\"{}\":{{", f.name())), "{f:?}");
    }
    assert!(report.ends_with("]}\n"));
}

#[test]
fn a_refusal_report_names_the_reason_and_redacts_the_profile() {
    let profile = std::env::var("USERPROFILE").unwrap();
    let mut u = Unavailable::new(
        ReasonCode::UnsafeDirectoryAcl,
        format!(
            "module audit after nvmlInit: foreign module in the process: {profile}\\x\\nvdep.dll"
        ),
    );
    u.modules = vec![
        "C:\\Windows\\System32\\ntdll.dll".to_owned(),
        format!("{profile}\\x\\nvdep.dll"),
    ];
    let report = of_refusal(&u, "0.1.0");
    assert!(report.contains("\"opened\":false"));
    assert!(report.contains("\"reason\":\"UnsafeDirectoryAcl\""));
    assert!(report.contains("%USERPROFILE%"));
    assert!(report.contains("\"retry\":true"));
    assert!(report.contains(
        "\"modules_at_refusal\":[{\"folder\":\"C:\\\\Windows\\\\System32\",\"name\":\"ntdll.dll\"},\
         {\"folder\":\"%USERPROFILE%\\\\x\",\"name\":\"nvdep.dll\"}]"
    ));
    assert!(!report.contains(&profile.replace('\\', "\\\\")));
}

/// This machine (hw tier, no NVIDIA GPU): the probe reports NotPresent.
#[test]
fn hw_the_probe_reports_no_nvml_here() {
    let report = probe(&Options::for_this_process().unwrap(), "0.1.0");
    assert!(
        report.contains("\"opened\":false,\"reason\":\"NotPresent\""),
        "{report}"
    );
}
