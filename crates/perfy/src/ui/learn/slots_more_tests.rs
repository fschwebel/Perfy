use super::*;
use crate::ui::format::NumberStyle;

fn profile() -> FormatProfile {
    FormatProfile::with_style(NumberStyle::Point, crate::ui::tz::TimeZone::utc())
}

fn value(list: &[(&str, &str)], name: &str) -> Option<String> {
    let f = facts(list);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    named(&m, name, &profile())
}

/// The gallery machine's memory and displays, and this machine's drives.
const DESKTOP: [(&str, &str); 22] = [
    ("cpu.vendor", "AuthenticAMD"),
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("memory.count", "2"),
    ("memory.0.locator", "DIMMA2"),
    ("memory.0.bank", "P0 CHANNEL A"),
    ("memory.0.size", "32 GiB"),
    ("memory.0.configured_speed", "6000 MT/s"),
    ("memory.0.part_number", "KF560C30BBEK2-64"),
    ("memory.1.locator", "DIMMB2"),
    ("memory.1.bank", "P0 CHANNEL B"),
    ("memory.1.size", "32 GiB"),
    ("memory.1.configured_speed", "6000 MT/s"),
    ("memory.1.part_number", "KF560C30BBEK2-64"),
    ("display.0.refresh_rates", "30.00, 60.00 Hz"),
    ("display.0.vrr", "not advertised"),
    ("display.1.refresh_rates", "60.00, 143.98 Hz"),
    ("display.1.vrr", "48-144 Hz"),
    ("disk.0.model", "WDC WD60EZAZ-00SF3B0"),
    ("disk.0.class", "hdd"),
    ("disk.1.model", "WD_BLACK SN850X 4000GB"),
    ("disk.1.class", "nvme"),
    ("disk.1.system", "yes"),
];

#[test]
fn the_memory_slots_read_modules_channels_and_part_numbers() {
    let v = |n: &str| value(&DESKTOP, n);
    assert_eq!(v("memory_channels").as_deref(), Some("2"));
    assert_eq!(
        v("memory_peak_bandwidth").as_deref(),
        Some("96.0\u{a0}GB/s")
    );
    assert_eq!(
        v("memory_slot_list").as_deref(),
        Some("DIMMA2 (channel A) and DIMMB2 (channel B)")
    );
    assert_eq!(v("memory_rated_speed").as_deref(), Some("6000\u{a0}MT/s"));
    // One module on an unknown channel, or a part number that does not decode: absent.
    let mut odd = DESKTOP.to_vec();
    odd.retain(|(k, _)| *k != "memory.1.bank");
    odd.push(("memory.1.locator", "DIMM 1"));
    odd.retain(|(k, v)| !(*k == "memory.1.locator" && *v == "DIMMB2"));
    assert_eq!(value(&odd, "memory_channels"), None);
    assert_eq!(value(&odd, "memory_peak_bandwidth"), None);
    assert_eq!(
        value(&odd, "memory_slot_list").as_deref(),
        Some("DIMMA2 (channel A) and DIMM 1")
    );
    let mut generic = DESKTOP.to_vec();
    generic.retain(|(k, _)| *k != "memory.1.part_number");
    generic.push(("memory.1.part_number", "Module maker 32 GB"));
    assert_eq!(value(&generic, "memory_rated_speed"), None);
}

#[test]
fn the_display_and_drive_slots_name_the_fastest_display_and_the_system_drive() {
    let v = |n: &str| value(&DESKTOP, n);
    assert_eq!(v("display_frame_period").as_deref(), Some("6.9\u{a0}ms"));
    assert_eq!(v("display_vrr").as_deref(), Some("48-144\u{a0}Hz"));
    assert_eq!(
        v("disk_list").as_deref(),
        Some("WDC WD60EZAZ-00SF3B0 (hard disk), WD_BLACK SN850X 4000GB (NVMe SSD)")
    );
    assert_eq!(
        v("system_disk").as_deref(),
        Some("WD_BLACK SN850X 4000GB")
    );
    assert_eq!(v("nvme_model").as_deref(), Some("WD_BLACK SN850X 4000GB"));
    let one = [
        ("display.0.refresh_rates", "60.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ];
    assert_eq!(value(&one, "display_vrr"), None);
    assert_eq!(
        value(&one, "display_frame_period").as_deref(),
        Some("16.7\u{a0}ms")
    );
}

#[test]
fn the_cpu_table_slots_follow_the_vendor() {
    let amd = [("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")];
    assert_eq!(value(&amd, "cpu_ppt").as_deref(), Some("200\u{a0}W"));
    assert!(value(&amd, "cpu_tjmax").is_some_and(|t| t.ends_with("degrees Celsius")));
    assert_eq!(value(&amd, "cpu_base_power"), None);
    let intel = [("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K")];
    assert_eq!(
        value(&intel, "cpu_base_power").as_deref(),
        Some("125\u{a0}W")
    );
    assert_eq!(
        value(&intel, "cpu_turbo_power").as_deref(),
        Some("253\u{a0}W")
    );
    assert_eq!(value(&intel, "cpu_ppt"), None);
    let unknown = [("cpu.name", "Some CPU 1234")];
    for n in ["cpu_ppt", "cpu_tjmax", "cpu_base_power"] {
        assert_eq!(value(&unknown, n), None, "{n}");
    }
}

#[test]
fn the_core_type_slots_read_the_groups() {
    let hybrid = [
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.pkg0.ccd0.kind", "p_cores"),
        ("cpu.pkg0.ccd1.kind", "e_cluster"),
        ("cpu.pkg0.ccd1.l2_bytes", "4194304"),
        ("cpu.pkg0.ccd2.kind", "e_cluster"),
        ("cpu.pkg0.ccd2.l2_bytes", "4194304"),
    ];
    assert_eq!(value(&hybrid, "e_cluster_count").as_deref(), Some("2"));
    assert_eq!(
        value(&hybrid, "e_cluster_l2").as_deref(),
        Some("4\u{a0}MiB")
    );
    assert_eq!(value(&hybrid, "fast_l3"), None, "Intel");
    let compact = [
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.pkg0.ccd0.efficiency_class", "1"),
        ("cpu.pkg0.ccd0.cores", "4"),
        ("cpu.pkg0.ccd0.l3_bytes", "16777216"),
        ("cpu.pkg0.ccd1.efficiency_class", "0"),
        ("cpu.pkg0.ccd1.cores", "8"),
        ("cpu.pkg0.ccd1.l3_bytes", "8388608"),
    ];
    assert_eq!(value(&compact, "fast_l3").as_deref(), Some("16\u{a0}MiB"));
    assert_eq!(value(&compact, "compact_l3").as_deref(), Some("8\u{a0}MiB"));
    let one_class = [
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.pkg0.ccd0.efficiency_class", "0"),
        ("cpu.pkg0.ccd0.cores", "8"),
    ];
    assert_eq!(value(&one_class, "fast_l3"), None);
}

#[test]
fn the_gpu_board_and_budget_slots() {
    let pc = [
        ("gpu.0.device", "1002:13C0"),
        ("gpu.0.name", "AMD Radeon(TM) Graphics"),
        ("gpu.0.kind", "integrated"),
        ("gpu.0.vram", "512 MiB"),
        ("gpu.1.device", "1002:7550"),
        ("gpu.1.name", "AMD Radeon RX 9070"),
        ("gpu.1.kind", "discrete"),
        ("gpu.1.bar_max", "16 GiB"),
        ("gpu.1.resizable_bar", "on"),
        ("board.manufacturer", "Board vendor"),
        ("board.product", "X870E desktop board"),
        ("cpu.pkg0.ccd0.lps", "16"),
        ("cpu.pkg0.ccd1.lps", "16"),
    ];
    let v = |n: &str| value(&pc, n);
    assert_eq!(v("igpu_name").as_deref(), Some("AMD Radeon Graphics"));
    assert_eq!(v("igpu_vram").as_deref(), Some("512\u{a0}MiB"));
    assert_eq!(v("render_gpu_bar").as_deref(), Some("16\u{a0}GiB"));
    assert_eq!(v("render_gpu_rebar").as_deref(), Some("on"));
    assert_eq!(
        v("board_name").as_deref(),
        Some("Board vendor X870E desktop board")
    );
    assert_eq!(v("self_budget_share").as_deref(), Some("0.047\u{a0}%"));
    let mut unknown_bar = pc.to_vec();
    unknown_bar.retain(|(k, _)| *k != "gpu.1.resizable_bar");
    unknown_bar.push(("gpu.1.resizable_bar", "unknown"));
    assert_eq!(value(&unknown_bar, "render_gpu_rebar"), None);
}

#[test]
fn the_battery_design_reads_the_first_system_battery_in_watt_hours() {
    let laptop = [
        ("battery.0.kind", "ups"),
        ("battery.0.units", "mWh"),
        ("battery.0.design", "900.0 Wh"),
        ("battery.1.kind", "system"),
        ("battery.1.units", "mWh"),
        ("battery.1.design", "56.0 Wh"),
    ];
    assert_eq!(
        value(&laptop, "battery_design").as_deref(),
        Some("56.0\u{a0}Wh")
    );
    let comma = FormatProfile::with_style(NumberStyle::Comma, crate::ui::tz::TimeZone::utc());
    let f = facts(&laptop);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    assert_eq!(
        named(&m, "battery_design", &comma).as_deref(),
        Some("56,0\u{a0}Wh")
    );
    for design in ["NaN Wh", "-1.0 Wh", "56.0", ""] {
        let odd = [
            ("battery.0.kind", "system"),
            ("battery.0.units", "mWh"),
            ("battery.0.design", design),
        ];
        assert_eq!(value(&odd, "battery_design"), None, "{design}");
    }
    let relative = [
        ("battery.0.kind", "system"),
        ("battery.0.units", "relative"),
        ("battery.0.design", "100"),
    ];
    assert_eq!(value(&relative, "battery_design"), None);
}

#[test]
fn hostile_values_give_no_value_or_an_escaped_one() {
    let hostile = [
        ("memory.0.size", "32 GiB"),
        ("memory.0.configured_speed", "NaN MT/s"),
        ("memory.0.locator", "\u{202e}<b>A</b>"),
        ("display.0.refresh_rates", "0.00, 5000.00 Hz"),
        ("disk.0.model", "\u{1b}[31mdisk"),
        ("board.manufacturer", "x"),
        ("cpu.pkg0.ccd0.lps", "0"),
    ];
    let v = |n: &str| value(&hostile, n);
    assert_eq!(v("memory_peak_bandwidth"), None);
    assert!(v("memory_slot_list").is_some_and(|s| !s.contains('\u{202e}')));
    assert_eq!(
        v("display_frame_period"),
        None,
        "5 kHz is outside 1 to 1000 Hz"
    );
    assert!(v("disk_list").is_some_and(|s| !s.contains('\u{1b}')));
    assert_eq!(v("board_name"), None, "no product");
    assert_eq!(v("self_budget_share"), None);
    for name in NAMES {
        assert!(value(&[], name).is_none(), "{name}");
    }
}
