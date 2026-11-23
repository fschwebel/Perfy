use super::*;
use crate::fake::{CURRENT, Fake, OLD};

/// Two GPUs of a current driver: the first answers every call, the second (a GeForce with "limited support")
/// answers NOT_SUPPORTED for power, energy, clock events and PCIe throughput.
const TWO_GPUS: &str = "
devices = 2
driver = 576.02
nvml = 12.576.02
d0.name = NVIDIA GeForce RTX 4070
d0.pci = 0000:01:00.0
d0.pci_id = 0x278610DE
d0.temp = 45
d0.power_mw = 120500
d0.energy_mj = 123456789
d0.clock_graphics = 2505
d0.clock_mem = 10501
d0.fans = 2
d0.fan0 = 35
d0.fan1 = 37
d0.mem_total = 12884901888
d0.mem_used = 2147483648
d0.util_gpu = 97
d0.util_mem = 41
d0.pstate = 0
d0.reasons = 0x4
d0.pcie_gen = 4
d0.pcie_width = 16
d0.pcie_tx = 12000
d0.pcie_rx = 3500
d0.pcie_gen_max = 4
d0.pcie_width_max = 16
d1.name = NVIDIA GeForce GTX 1650
d1.pci = 0000:0a:00.0
d1.temp = 38
d1.power_mw = !3
d1.clock_graphics = 300
d1.clock_mem = 405
d1.fans = 1
d1.fan0 = 30
d1.mem_total = 4294967296
d1.mem_used = 268435456
d1.util_gpu = 2
d1.util_mem = 1
d1.pstate = 8
d1.pcie_gen = 1
d1.pcie_width = 16
";

fn located(id: &str, bus: u32, device: u32, function: u32) -> (String, Location) {
    (
        id.to_owned(),
        Location {
            bus,
            device,
            function,
        },
    )
}

fn pci_devices() -> Vec<(String, Location)> {
    vec![
        located(
            "PCI\\VEN_10DE&DEV_2786&SUBSYS_00000000&REV_A1\\4&1&0&0008",
            1,
            0,
            0,
        ),
        located(
            "PCI\\VEN_10DE&DEV_22BC&SUBSYS_00000000&REV_A1\\4&1&1&0008",
            1,
            0,
            1,
        ),
        located(
            "PCI\\VEN_10DE&DEV_1F82&SUBSYS_00000000&REV_A1\\6&2&0&0048",
            0x0A,
            0,
            0,
        ),
    ]
}

#[test]
fn bus_ids_parse_with_short_and_long_domains() {
    let a = parse_bus_id("00000000:01:00.0").unwrap();
    assert_eq!(
        a,
        PciAddress {
            domain: 0,
            bus: 1,
            device: 0,
            function: 0
        }
    );
    assert_eq!(parse_bus_id("0001:0A:1F.7").unwrap().bus, 0x0A);
    assert_eq!(a.to_string(), "0000:01:00.0");
    for bad in [
        "",
        "01:00.0",
        "0000:01:00",
        "0000:100:00.0",
        "0000:01:20.0",
        "0000:01:00.8",
        "0:1:2:3.0",
    ] {
        assert_eq!(parse_bus_id(bad), None, "{bad}");
    }
}

#[test]
fn a_gpu_matches_the_one_pci_device_at_its_location() {
    let devices = pci_devices();
    let gpu = parse_bus_id("00000000:01:00.0").unwrap();
    assert_eq!(
        match_pnp(gpu, &devices).as_deref(),
        Some(devices[0].0.as_str())
    );
    let audio = parse_bus_id("00000000:01:00.1").unwrap();
    assert_eq!(
        match_pnp(audio, &devices).as_deref(),
        Some(devices[1].0.as_str())
    );
    let nowhere = parse_bus_id("00000000:02:00.0").unwrap();
    assert_eq!(match_pnp(nowhere, &devices), None);
    let mut twice = devices.clone();
    twice.push(located("PCI\\VEN_10DE&DEV_2786\\other-segment", 1, 0, 0));
    assert_eq!(match_pnp(gpu, &twice), None, "ambiguous: no instance id");
}

/// The fake of a current driver: both GPUs are found, named and matched to their PCI devices; the support map
/// follows the script (GeForce "limited support": NOT_SUPPORTED per field), and shutdown runs once on drop.
#[test]
fn the_gpus_and_their_support_follow_the_driver() {
    let fake = Fake::new(CURRENT, TWO_GPUS);
    let monitor = fake.open().unwrap();
    assert_eq!(monitor.count(), 2);
    assert_eq!(monitor.version(), None, "the fake has no version resource");
    assert_eq!(monitor.nvml().driver_version().as_deref(), Ok("576.02"));
    assert_eq!(monitor.nvml().nvml_version().as_deref(), Ok("12.576.02"));
    let gpus = monitor.gpus_with(&pci_devices());
    assert_eq!(gpus.len(), 2);
    assert_eq!(gpus[0].name.as_deref(), Ok("NVIDIA GeForce RTX 4070"));
    assert_eq!(gpus[0].pci.map(|(a, id)| (a.bus, id)), Ok((1, 0x2786_10DE)));
    assert_eq!(gpus[0].pnp.as_deref(), Some(pci_devices()[0].0.as_str()));
    assert_eq!(gpus[1].pnp.as_deref(), Some(pci_devices()[2].0.as_str()));
    assert!(Field::ALL.iter().all(|&f| gpus[0].supports(f)));
    for f in [
        Field::Power,
        Field::Energy,
        Field::ClockEventReasons,
        Field::PcieTx,
        Field::PcieRx,
    ] {
        assert!(!gpus[1].supports(f), "{f:?}");
        assert!(
            gpus[1].support.contains(&(f, Err(codes::NOT_SUPPORTED))),
            "{f:?}"
        );
    }
    assert!(gpus[1].supports(Field::Temperature));
    assert_eq!(fake.counter(2), 1, "one live initialisation");
    drop(monitor);
    assert_eq!(
        (fake.counter(0), fake.counter(1), fake.counter(2)),
        (1, 1, 0)
    );
}

/// A read returns every answering field in SI units; a field that fails at a read is left out.
#[test]
fn a_read_converts_to_si_and_leaves_out_failed_fields() {
    let fake = Fake::new(CURRENT, TWO_GPUS);
    let monitor = fake.open().unwrap();
    let read = monitor.sample(&monitor.plan_all()).unwrap().gpus;
    assert_eq!(read.len(), 2);
    let value = |gpu: usize, f: Field| {
        read[gpu]
            .values
            .iter()
            .find(|(g, _)| *g == f)
            .map(|(_, v)| *v)
    };
    assert_eq!(value(0, Field::Temperature), Some(45.0));
    assert_eq!(value(0, Field::Power), Some(120.5));
    assert_eq!(value(0, Field::Energy), Some(123_456.789));
    assert_eq!(value(0, Field::GraphicsClock), Some(2.505e9));
    assert_eq!(value(0, Field::MemoryClock), Some(10.501e9));
    assert_eq!(value(0, Field::FanDuty), Some(0.37), "the highest fan");
    assert_eq!(value(0, Field::MemoryUsed), Some(2_147_483_648.0));
    assert_eq!(value(0, Field::MemoryTotal), Some(12_884_901_888.0));
    assert_eq!(value(0, Field::GpuUtilization), Some(0.97));
    assert_eq!(value(0, Field::MemoryUtilization), Some(0.41));
    assert_eq!(value(0, Field::PerformanceState), Some(0.0));
    assert_eq!(value(0, Field::ClockEventReasons), Some(4.0));
    assert_eq!(value(0, Field::PcieGeneration), Some(4.0));
    assert_eq!(value(0, Field::PcieWidth), Some(16.0));
    assert_eq!(value(0, Field::PcieTx), Some(12_288_000.0));
    assert_eq!(value(0, Field::PcieRx), Some(3_584_000.0));
    // Item 411 (G-12): the link the card and the system allow.
    assert_eq!(value(0, Field::PcieGenerationMax), Some(4.0));
    assert_eq!(value(0, Field::PcieWidthMax), Some(16.0));
    assert_eq!(value(1, Field::Power), None, "NOT_SUPPORTED");
    assert_eq!(value(1, Field::PerformanceState), Some(8.0));
    fake.script(&format!("{TWO_GPUS}\nd0.temp = !15\nd0.pstate = 32\n"));
    let read = monitor.sample(&monitor.plan_all()).unwrap().gpus;
    let fields: Vec<Field> = read[0].values.iter().map(|(f, _)| *f).collect();
    assert!(
        !fields.contains(&Field::Temperature),
        "GPU_IS_LOST at this read"
    );
    assert!(
        !fields.contains(&Field::PerformanceState),
        "P-state unknown"
    );
    assert!(fields.contains(&Field::Power));
}

/// A device count that changes after open fails the read (the agent then reopens).
#[test]
fn a_changed_device_count_fails_the_read() {
    let fake = Fake::new(CURRENT, TWO_GPUS);
    let monitor = fake.open().unwrap();
    fake.script(&format!("{TWO_GPUS}\ndevices = 1\n"));
    assert_eq!(monitor.sample(&monitor.plan_all()), Err(codes::NOT_FOUND));
    fake.script(&format!("{TWO_GPUS}\ncount = !15\n"));
    assert_eq!(monitor.sample(&monitor.plan_all()), Err(codes::GPU_IS_LOST));
}

/// An initialisation failure is reported with its reason (no driver: NotPresent) and nothing stays initialised.
#[test]
fn an_init_failure_is_reported_with_its_reason() {
    let fake = Fake::new(CURRENT, "init = 9\n");
    let u = fake.open().err().unwrap();
    assert_eq!(u.reason, ReasonCode::NotPresent);
    assert!(u.detail.contains("DRIVER_NOT_LOADED"), "{}", u.detail);
    assert_eq!(fake.counter(2), 0);
    fake.script("init = 18\n");
    assert_eq!(fake.open().err().unwrap().reason, ReasonCode::Transient);
    fake.script("count = !4\n");
    let u = fake.open().err().unwrap();
    assert_eq!(u.reason, ReasonCode::NeedsElevation);
    assert_eq!(fake.counter(2), 0, "shut down again after the failed count");
}

/// An older driver without the `_v2` symbols: the unversioned init, count and handle pair, the unversioned fan
/// call and the deprecated throttle-reasons call are used; the calls it lacks are FUNCTION_NOT_FOUND.
#[test]
fn an_older_driver_falls_back_to_the_unversioned_symbols() {
    let fake = Fake::new(
        OLD,
        "devices = 1\nd0.temp = 50\nd0.fan = 44\nd0.reasons = 0x21\nd0.mem_total = 100\nd0.mem_used = 40\n",
    );
    let monitor = fake.open().unwrap();
    let resolved = monitor.nvml().resolved();
    assert_eq!(resolved[0], Some("nvmlInit"));
    assert_eq!(resolved[2], Some("nvmlDeviceGetCount"));
    assert_eq!(resolved[3], Some("nvmlDeviceGetHandleByIndex"));
    assert_eq!(resolved[7], None, "no nvmlDeviceGetPciInfo_v3");
    assert_eq!(
        resolved[18],
        Some("nvmlDeviceGetCurrentClocksThrottleReasons")
    );
    let gpus = monitor.gpus_with(&pci_devices());
    assert_eq!(gpus[0].pci, Err(codes::FUNCTION_NOT_FOUND));
    assert_eq!(gpus[0].pnp, None, "no PCI location: not matched");
    assert!(gpus[0].supports(Field::FanDuty), "unversioned fan call");
    assert!(gpus[0].supports(Field::ClockEventReasons));
    assert!(
        gpus[0]
            .support
            .contains(&(Field::PcieGeneration, Err(codes::FUNCTION_NOT_FOUND)))
    );
    let read = monitor
        .sample(&[(0, vec![Field::FanDuty, Field::ClockEventReasons])])
        .unwrap()
        .gpus;
    assert_eq!(
        read[0].values,
        [(Field::FanDuty, 0.44), (Field::ClockEventReasons, 33.0)]
    );
}

/// The production loader refuses the unsigned fake: from its user-writable folder at the ACL step, and its
/// signature check alone refuses it as unsigned (C-D4: only an NVIDIA-signed file in admin-only folders loads).
#[test]
fn the_production_loader_refuses_an_unsigned_dll() {
    let fake = Fake::new(CURRENT, TWO_GPUS);
    let refusal = vendor::verify_range(
        fake.path(),
        &pins::RANGE,
        perfy_win::vendor::Links::Single,
        vendor::unix_now(),
    )
    .err()
    .unwrap();
    assert_eq!(
        reason_of(&refusal),
        ReasonCode::UnsafeDirectoryAcl,
        "{refusal}"
    );
    let held = vendor::HeldFile::open(fake.path()).unwrap();
    let unsigned = held
        .check_signature(pins::RANGE.signature, pins::RANGE.signer)
        .err()
        .unwrap();
    assert_eq!(
        reason_of(&unsigned),
        ReasonCode::SignatureInvalid,
        "{unsigned}"
    );
    let opts = Options {
        system32: fake.path().rsplit_once('\\').unwrap().0.to_owned(),
        program_files: None,
        install_dir: String::new(),
    };
    let copy = format!("{}\\{}", opts.system32, pins::NVML_DLL);
    std::fs::copy(fake.path(), &copy).unwrap();
    let u = Monitor::open(&opts).err().unwrap();
    assert_eq!(u.reason, ReasonCode::UnsafeDirectoryAcl, "{}", u.detail);
}

/// No `nvml.dll` in any candidate folder: NotPresent, naming the paths tried.
#[test]
fn no_library_is_not_present() {
    let dir = perfy_testkit::TestDir::new("nvml-none");
    let folder = dir.path().to_str().unwrap().to_owned();
    let opts = Options {
        system32: folder.clone(),
        program_files: Some(folder),
        install_dir: String::new(),
    };
    let u = Monitor::open(&opts).err().unwrap();
    assert_eq!(u.reason, ReasonCode::NotPresent);
    assert!(u.detail.contains("NVSMI"), "{}", u.detail);
}

/// This machine (hw tier, no NVIDIA GPU): the real System32 has no `nvml.dll`, so the source is NotPresent.
#[test]
fn hw_this_machine_has_no_nvml() {
    let u = Monitor::open(&Options::for_this_process().unwrap())
        .err()
        .unwrap();
    assert_eq!(u.reason, ReasonCode::NotPresent, "{}", u.detail);
}

#[test]
fn profile_paths_are_redacted() {
    let profile = std::env::var("USERPROFILE").unwrap();
    let text = format!("refused {profile}\\x\\nvml.dll");
    assert_eq!(redact_profile(&text), "refused %USERPROFILE%\\x\\nvml.dll");
}

/// R26-F07: a read asks NVML only for the fields of its plan (the agent plans the declared, supported fields of
/// the declared GPUs), not for every field of every device.
#[test]
fn a_read_asks_only_for_the_planned_fields() {
    let fake = Fake::new(CURRENT, TWO_GPUS);
    let monitor = fake.open().unwrap();
    let before = fake.counter(3);
    let reads = monitor.sample(&[(1, vec![Field::Temperature])]).unwrap();
    assert_eq!(fake.counter(3) - before, 1, "one device field read");
    assert_eq!(reads.gpus.len(), 1);
    assert_eq!(reads.gpus[0].values, [(Field::Temperature, 38.0)]);
    assert_eq!(reads.pcie_call, None, "no PCIe call planned");
}

/// R26-F07: the slowest PCIe throughput call of a read is measured, so the agent can space out a call that waits
/// for its counter window.
#[test]
fn the_slowest_pcie_call_is_measured() {
    let fake = Fake::new(CURRENT, &format!("{TWO_GPUS}\npcie_delay_ms = 30\n"));
    let monitor = fake.open().unwrap();
    let reads = monitor
        .sample(&[(0, vec![Field::PcieTx, Field::Temperature])])
        .unwrap();
    assert!(
        reads.pcie_call.unwrap() >= std::time::Duration::from_millis(30),
        "{:?}",
        reads.pcie_call
    );
}

/// R26-F01: the module audit is process-wide, so a file one vendor verified and loaded passes the other vendor's
/// audit: the AMD source's periodic audit accepts NVML loaded from a folder of its own (here the fake, outside
/// System32), and stops accepting it once NVML is unloaded. The list assertions are independent of the test runner
/// (R26b-F06): the fake is a private copy at a path no other test uses, so the list entry and the module checked
/// are this test's own even when tests share one process. The AMD audit is process-wide, though (R26c-F04): under
/// `cargo test` threads another test's fake can sit between its load and its registration and make the audit refuse
/// it, so that assertion needs a process of its own, which the gate's nextest gives every test.
#[test]
fn a_file_one_vendor_loaded_passes_the_other_vendors_audit() {
    let amd = perfy_gpu_amd::dump::Options::for_this_process().unwrap();
    let fake = Fake::new(CURRENT, TWO_GPUS);
    let path = fake.path().to_owned();
    let monitor = fake.open().unwrap();
    assert!(vendor::loaded_vendor_files().contains(&path));
    let audit = perfy_gpu_amd::monitor::audit(&amd);
    assert!(audit.is_ok(), "{audit:?}");
    drop(monitor);
    drop(fake);
    assert!(!vendor::loaded_vendor_files().contains(&path));
    assert!(!vendor::is_module_loaded(&path).unwrap());
}

/// R26-F02 interim guard and R26b-F02: after a foreign-module refusal, a module that left with NVML, or that was in
/// the process before NVML was loaded, lets the source retry; one that came with NVML and stays loaded stops the
/// retries.
#[test]
fn a_foreign_module_that_came_with_nvml_and_stays_stops_the_retries() {
    let mut gone = Unavailable::new(ReasonCode::UnsafeDirectoryAcl, "audit".to_owned());
    gone.foreign = Some(r"C:\perfy-no-such-folder\gone.dll".to_owned());
    assert!(settle(gone, &[]).retry);
    let loaded = vendor::loaded_modules().unwrap()[0].clone();
    let mut stays = Unavailable::new(ReasonCode::UnsafeDirectoryAcl, "audit".to_owned());
    stays.foreign = Some(loaded.clone());
    let came_before = settle(stays.clone(), std::slice::from_ref(&loaded));
    assert!(came_before.retry, "not brought by NVML");
    assert!(
        came_before.detail.contains("before NVML"),
        "{}",
        came_before.detail
    );
    let settled = settle(stays, &[]);
    assert!(!settled.retry);
    assert!(
        settled.detail.contains("stays loaded"),
        "{}",
        settled.detail
    );
    let plain = Unavailable::new(ReasonCode::NotPresent, "none".to_owned());
    assert!(settle(plain, &[]).retry, "not a foreign-module refusal");
}

/// R26c-F03: the attribution list is the listing before the first NVML load. A second foreign module that the first
/// NVML session brought is in the process before a later load, yet still counts as NVML's while it stays (the
/// retries stop), instead of being judged "in the process before NVML" (NVML loaded and unloaded every retry).
#[test]
fn a_foreign_module_an_earlier_nvml_session_brought_still_counts_as_nvml_s() {
    let first = std::sync::OnceLock::new();
    let second = vendor::loaded_modules().unwrap()[0].clone();
    let before_first_load = vec![r"C:\Windows\System32\kernel32.dll".to_owned()];
    assert_eq!(
        base_at_load(&first, Ok(before_first_load.clone())),
        Ok(before_first_load.clone())
    );
    // The later load: the second module is in the process already, the base still is the first listing.
    let later = vec![before_first_load[0].clone(), second.clone()];
    let base = base_at_load(&first, Ok(later)).unwrap();
    assert_eq!(base, before_first_load);
    let mut refused = Unavailable::new(ReasonCode::UnsafeDirectoryAcl, "audit".to_owned());
    refused.foreign = Some(second);
    let settled = settle(refused, &base);
    assert!(!settled.retry, "{}", settled.detail);
}

/// T5-F05, N1r2b-I03: the base is fixed by the listing before the first load attempt, so a later listing (taken after
/// NVML code ran once, even in a load that then failed) never becomes the base.
#[test]
fn a_listing_after_the_first_load_never_becomes_the_base() {
    let first = std::sync::OnceLock::new();
    let before = vec![r"C:\Windows\System32\kernel32.dll".to_owned()];
    assert_eq!(base_at_load(&first, Ok(before.clone())), Ok(before.clone()));
    // That load failed after NVML code ran; a later listing holds the module NVML brought.
    let brought = vendor::loaded_modules().unwrap()[0].clone();
    let base = base_at_load(&first, Ok(vec![before[0].clone(), brought.clone()])).unwrap();
    assert_eq!(base, before);
    let mut refused = Unavailable::new(ReasonCode::UnsafeDirectoryAcl, "audit".to_owned());
    refused.foreign = Some(brought);
    assert!(!settle(refused, &base).retry);
}

/// N1r2b-I03: with no base fixed yet, a failed listing refuses the open as `Transient` (retried) before NVML is
/// loaded, and leaves the base open, so a later attempt with a real listing fixes a real base instead of an empty
/// one that would attribute every foreign module to NVML for the whole session.
#[test]
fn a_failed_listing_before_the_first_load_refuses_the_open_and_fixes_no_base() {
    let first = std::sync::OnceLock::new();
    let refused = base_at_load(&first, Err("enumeration failed".to_owned())).unwrap_err();
    assert_eq!(
        (refused.reason, refused.retry, first.get().is_none()),
        (ReasonCode::Transient, true, true),
        "{}",
        refused.detail
    );
    let listing = vec![r"C:\Windows\System32\kernel32.dll".to_owned()];
    assert_eq!(
        base_at_load(&first, Ok(listing.clone())),
        Ok(listing.clone())
    );
    assert_eq!(first.get(), Some(&listing));
    // Once fixed, a failed listing no longer matters: the base is kept.
    assert_eq!(base_at_load(&first, Err("again".to_owned())), Ok(listing));
}
