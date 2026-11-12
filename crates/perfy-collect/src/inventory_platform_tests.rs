#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use perfy_testkit::prop::check;

/// One SMBIOS structure: `len` bytes of formatted area (header included) with `fields` written at their
/// offsets, and its string set.
fn structure(kind: u8, len: usize, fields: &[(usize, &[u8])], strings: &[&str]) -> Structure {
    let mut formatted = vec![0u8; len];
    formatted[0] = kind;
    formatted[1] = len as u8;
    for (off, bytes) in fields {
        formatted[*off..*off + bytes.len()].copy_from_slice(bytes);
    }
    Structure {
        kind,
        handle: 0,
        formatted,
        strings: strings.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn table(structures: Vec<Structure>) -> Table {
    Table {
        major: 3,
        minor: 8,
        structures,
    }
}

fn w(v: u16) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn dw(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

/// A DDR5 module of `size_word` with speed words, configured voltage and the serial and asset tag strings
/// that must never be read (string 3 and 4).
fn dimm(locator: &str, size_word: u16, speed: u16, configured: u16, mv: u16) -> Structure {
    structure(
        MEMORY_DEVICE,
        0x5C,
        &[
            (MEM_SIZE, &w(size_word)),
            (MEM_LOCATOR, &[1]),
            (MEM_TYPE, &[0x22]),
            (MEM_SPEED, &w(speed)),
            (MEM_MANUFACTURER, &[2]),
            (0x18, &[3]),
            (0x19, &[4]),
            (MEM_PART, &[5]),
            (MEM_CONFIGURED_SPEED, &w(configured)),
            (MEM_CONFIGURED_VOLTAGE, &w(mv)),
        ],
        &[
            locator,
            "Unknown",
            "SERIAL-0123456789",
            "ASSET-TAG-42",
            "F5-6000J3040G32GX2-FX5   ",
        ],
    )
}

/// The device with its Bank Locator (offset 0x11) set to a new string.
fn banked(mut d: Structure, bank: &str) -> Structure {
    d.strings.push(bank.to_owned());
    d.formatted[MEM_BANK] = d.strings.len() as u8;
    d
}

/// A module of 32 GiB or more: size word 0x7FFF and the size in MiB in the extended field.
fn extended(mut d: Structure, mib: u32) -> Structure {
    d.formatted[MEM_EXTENDED_SIZE..MEM_EXTENDED_SIZE + 4].copy_from_slice(&dw(mib));
    d
}

/// This machine's SMBIOS shape (scrubbed; locators and bank locators as read on 2026-10-04): BIOS, board
/// with a serial, four DDR5 sockets of which A2 and B2 are populated, a populated processor socket.
fn this_machine() -> Table {
    table(vec![
        structure(
            BIOS,
            0x1A,
            &[(BIOS_VENDOR, &[1]), (BIOS_VERSION, &[2]), (BIOS_DATE, &[3])],
            &[
                "American Megatrends International, LLC.",
                "1.A50",
                "02/14/2025",
            ],
        ),
        structure(
            BASEBOARD,
            0x0F,
            &[
                (BOARD_MANUFACTURER, &[1]),
                (BOARD_PRODUCT, &[2]),
                (0x06, &[3]),
                (0x07, &[4]),
                (0x08, &[5]),
            ],
            &[
                "Micro-Star International Co., Ltd.",
                "MPG X870E CARBON WIFI (MS-7E49)",
                "1.0",
                "BOARD-SERIAL-77",
                "Default string",
            ],
        ),
        structure(
            PROCESSOR,
            0x30,
            &[(CPU_VERSION, &[1]), (CPU_STATUS, &[0x41]), (0x20, &[2])],
            &["AMD Ryzen 9 9950X3D 16-Core Processor", "CPU-SERIAL-9"],
        ),
        banked(dimm("DIMMA1", 0, 0, 0, 0), "P0 CHANNEL A"),
        banked(
            extended(dimm("DIMMA2", 0x7FFF, 4800, 4800, 1100), 32_768),
            "P0 CHANNEL A",
        ),
        banked(dimm("DIMMB1", 0, 0, 0, 0), "P0 CHANNEL B"),
        banked(
            extended(dimm("DIMMB2", 0x7FFF, 4800, 4800, 1100), 32_768),
            "P0 CHANNEL B",
        ),
    ])
}

fn items(t: &Table) -> Vec<(String, String)> {
    let mut f = Facts::default();
    smbios_items(&mut f, t);
    f.into_snapshot(Timestamp::from_secs(0))
        .items()
        .iter()
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect()
}

fn get<'a>(items: &'a [(String, String)], key: &str) -> Option<&'a str> {
    items
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

#[test]
fn smbios_gives_the_keys_and_formats_the_advice_rules_parse() {
    let i = items(&this_machine());
    let want = [
        ("bios.date", "2025-02-14"),
        ("bios.vendor", "American Megatrends International, LLC."),
        ("bios.version", "1.A50"),
        ("board.manufacturer", "Micro-Star International Co., Ltd."),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("memory.0.bank", "P0 CHANNEL A"),
        ("memory.0.configured_speed", "4800 MT/s"),
        ("memory.0.configured_voltage", "1100 mV"),
        ("memory.0.locator", "DIMMA2"),
        ("memory.0.manufacturer", "Unknown"),
        ("memory.0.part_number", "F5-6000J3040G32GX2-FX5"),
        ("memory.0.size", "32 GiB"),
        ("memory.0.speed", "4800 MT/s"),
        ("memory.0.type", "DDR5"),
        ("memory.1.bank", "P0 CHANNEL B"),
        ("memory.1.configured_speed", "4800 MT/s"),
        ("memory.1.configured_voltage", "1100 mV"),
        ("memory.1.locator", "DIMMB2"),
        ("memory.1.manufacturer", "Unknown"),
        ("memory.1.part_number", "F5-6000J3040G32GX2-FX5"),
        ("memory.1.size", "32 GiB"),
        ("memory.1.speed", "4800 MT/s"),
        ("memory.1.type", "DDR5"),
        ("memory.count", "2"),
        ("memory.slot.0.bank", "P0 CHANNEL A"),
        ("memory.slot.0.locator", "DIMMA1"),
        ("memory.slot.0.populated", "no"),
        ("memory.slot.1.bank", "P0 CHANNEL A"),
        ("memory.slot.1.locator", "DIMMA2"),
        ("memory.slot.1.populated", "yes"),
        ("memory.slot.2.bank", "P0 CHANNEL B"),
        ("memory.slot.2.locator", "DIMMB1"),
        ("memory.slot.2.populated", "no"),
        ("memory.slot.3.bank", "P0 CHANNEL B"),
        ("memory.slot.3.locator", "DIMMB2"),
        ("memory.slot.3.populated", "yes"),
        ("memory.slots", "4"),
    ];
    let got: Vec<(&str, &str)> = i.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(got, want);
}

#[test]
fn serials_asset_tags_and_unread_strings_never_reach_the_items() {
    let i = items(&this_machine());
    for (_, v) in &i {
        // Serials and asset tags of types 2, 4 and 17, and the board's unread asset tag string.
        for secret in ["SERIAL", "ASSET", "Default string"] {
            assert!(!v.contains(secret), "{v:?} holds {secret:?}");
        }
    }
}

/// A system structure (type 1) of `len` bytes: manufacturer, product, version, serial, a UUID with every byte
/// set, and the SKU and family strings (SMBIOS 2.4 layout; `len` 0x19 is the 2.1 layout without SKU).
fn system(len: usize, manufacturer: &str, product: &str, sku: &str) -> Structure {
    let uuid = [0xA5u8; 16];
    let mut fields: Vec<(usize, &[u8])> = vec![
        (SYSTEM_MANUFACTURER, &[1]),
        (SYSTEM_PRODUCT, &[2]),
        (0x06, &[3]),
        (0x07, &[4]),
        (0x08, &uuid),
    ];
    if len > SYSTEM_SKU {
        fields.push((SYSTEM_SKU, &[5]));
        fields.push((0x1A, &[6]));
    }
    structure(
        SYSTEM,
        len,
        &fields,
        &[
            manufacturer,
            product,
            "VERSION-STRING",
            "SYSTEM-SERIAL-31",
            sku,
            "FAMILY-STRING",
        ],
    )
}

#[test]
fn the_oem_system_keys_come_from_smbios_type_1_without_serial_or_uuid() {
    let i = items(&table(vec![
        system(
            0x1B,
            "LENOVO",
            "21AHCTO1WW",
            "LENOVO_MT_21AH_BU_Think_FM_ThinkPad T14 Gen 3",
        ),
        structure(
            BASEBOARD,
            0x0F,
            &[(BOARD_MANUFACTURER, &[1]), (BOARD_PRODUCT, &[2])],
            &["LENOVO", "21AHCTO1WW"],
        ),
    ]));
    let got: Vec<(&str, &str)> = i.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        got,
        [
            ("board.manufacturer", "LENOVO"),
            ("board.product", "21AHCTO1WW"),
            ("system.manufacturer", "LENOVO"),
            ("system.product", "21AHCTO1WW"),
        ]
    );
    for (_, v) in &i {
        for unread in ["SERIAL", "VERSION-STRING", "FAMILY-STRING"] {
            assert!(!v.contains(unread), "{v:?} holds {unread:?}");
        }
    }
}

/// R14-F03 (data minimisation): the SKU is integrator-defined text, kept only on a Dell system, whose catalog key
/// it is.
#[test]
fn the_system_sku_is_kept_only_on_a_dell_system() {
    for (manufacturer, kept) in [
        ("Dell Inc.", true),
        ("LENOVO", false),
        ("HP", false),
        ("Micro-Star International Co., Ltd.", false),
    ] {
        let i = items(&table(vec![system(0x1B, manufacturer, "Model", "0A1F")]));
        assert_eq!(get(&i, "system.manufacturer"), Some(manufacturer));
        assert_eq!(
            get(&i, "system.sku"),
            kept.then_some("0A1F"),
            "{manufacturer}"
        );
    }
}

#[test]
fn a_system_structure_before_smbios_2_4_gives_no_sku() {
    let i = items(&table(vec![system(
        0x19,
        "Dell Inc.",
        "Latitude 7420",
        "0A1F",
    )]));
    assert_eq!(get(&i, "system.manufacturer"), Some("Dell Inc."));
    assert_eq!(get(&i, "system.product"), Some("Latitude 7420"));
    assert_eq!(
        get(&i, "system.sku"),
        None,
        "offset 0x19 is beyond a 2.1 structure"
    );
}

#[test]
fn extended_sizes_and_speeds_and_unknown_values() {
    let mut big = extended(dimm("A", 0x7FFF, 0xFFFF, 0xFFFF, 0), 0x8002_0000);
    big.formatted[MEM_EXTENDED_SPEED..MEM_EXTENDED_SPEED + 4].copy_from_slice(&dw(8000));
    big.formatted[MEM_EXTENDED_CONFIGURED_SPEED..MEM_EXTENDED_CONFIGURED_SPEED + 4]
        .copy_from_slice(&dw(0));
    // Bit 15 means KiB: 0x8000 alone is 0 KiB (an empty value), not 32 GiB.
    let kib = dimm("B", 0x8000 | 512, 0, 0, 0);
    let unknown = dimm("C", 0xFFFF, 3200, 3200, 1200);
    let i = items(&table(vec![big, kib, unknown]));
    assert_eq!(get(&i, "memory.0.size"), Some("128 GiB"), "bit 31 masked");
    assert_eq!(get(&i, "memory.0.speed"), Some("8000 MT/s"));
    assert_eq!(get(&i, "memory.0.configured_speed"), None, "extended 0");
    assert_eq!(
        get(&i, "memory.0.configured_voltage"),
        None,
        "0 mV is unknown"
    );
    assert_eq!(get(&i, "memory.1.size"), Some("524288 B"), "512 KiB");
    assert_eq!(get(&i, "memory.1.speed"), None, "0 MT/s is unknown");
    assert_eq!(get(&i, "memory.2.size"), None, "size 0xFFFF is unknown");
    assert_eq!(get(&i, "memory.2.configured_voltage"), Some("1200 mV"));
    assert_eq!(get(&i, "memory.count"), Some("3"));
}

#[test]
fn short_structures_give_only_the_fields_they_hold() {
    // An SMBIOS 2.0 memory device (0x15 bytes) has no speed, part number or voltage; a 2.0 BIOS structure
    // (0x12 bytes) still has its date.
    let old = structure(
        MEMORY_DEVICE,
        0x15,
        &[(MEM_SIZE, &w(1024)), (MEM_LOCATOR, &[1])],
        &["SLOT1"],
    );
    let bios = structure(BIOS, 0x09, &[(BIOS_DATE, &[1])], &["06/30/99"]);
    let i = items(&table(vec![bios, old]));
    assert_eq!(get(&i, "bios.date"), Some("06/30/99"), "kept raw");
    assert_eq!(get(&i, "memory.0.size"), Some("1 GiB"));
    assert_eq!(get(&i, "memory.0.locator"), Some("SLOT1"));
    for key in [
        "speed",
        "configured_speed",
        "configured_voltage",
        "part_number",
        "type",
    ] {
        assert_eq!(get(&i, &format!("memory.0.{key}")), None, "{key}");
    }
}

/// The Bank Locator string: absent when the structure is too short for offset 0x11 (SMBIOS 2.0 devices
/// without it), when its string number is 0 (no string) or beyond the string set, or when the string is blank.
#[test]
fn bank_locators_are_absent_empty_or_out_of_range_without_a_guess() {
    let short = structure(
        MEMORY_DEVICE,
        0x11,
        &[(MEM_SIZE, &w(1024)), (MEM_LOCATOR, &[1])],
        &["SLOT1", "BANK 0"],
    );
    let mut none = dimm("DIMMA1", 1024, 0, 0, 0);
    none.formatted[MEM_BANK] = 0;
    let mut beyond = dimm("DIMMA2", 1024, 0, 0, 0);
    beyond.formatted[MEM_BANK] = 9;
    let blank = banked(dimm("DIMMB1", 1024, 0, 0, 0), "   ");
    let good = banked(dimm("DIMMB2", 1024, 0, 0, 0), " P0 CHANNEL B ");
    let i = items(&table(vec![short, none, beyond, blank, good]));
    for n in 0..4 {
        assert_eq!(get(&i, &format!("memory.{n}.bank")), None, "module {n}");
        assert_eq!(get(&i, &format!("memory.slot.{n}.bank")), None, "slot {n}");
    }
    assert_eq!(get(&i, "memory.4.bank"), Some("P0 CHANNEL B"), "trimmed");
    assert_eq!(get(&i, "memory.slot.4.bank"), Some("P0 CHANNEL B"));
    assert_eq!(get(&i, "memory.slot.0.locator"), Some("SLOT1"));
}

#[test]
fn every_slot_is_listed_with_its_population() {
    let i = items(&this_machine());
    let populated: Vec<&str> = (0..4)
        .filter_map(|j| get(&i, &format!("memory.slot.{j}.populated")))
        .collect();
    assert_eq!(populated, ["no", "yes", "no", "yes"]);
    assert_eq!(get(&i, "memory.slot.4.populated"), None);
}

#[test]
fn empty_tables_and_unpopulated_processors() {
    assert!(items(&table(vec![])).is_empty());
    let idle = structure(
        PROCESSOR,
        0x1A,
        &[(CPU_VERSION, &[1]), (CPU_STATUS, &[0])],
        &["Empty socket"],
    );
    let used = structure(
        PROCESSOR,
        0x1A,
        &[(CPU_VERSION, &[1]), (CPU_STATUS, &[0x41])],
        &["Real CPU"],
    );
    let i = items(&table(vec![idle.clone(), used]));
    assert_eq!(
        get(&i, "cpu.name"),
        Some("Real CPU"),
        "the populated socket"
    );
    let i = items(&table(vec![idle]));
    assert_eq!(get(&i, "cpu.name"), Some("Empty socket"), "else the first");
}

#[test]
fn iso_dates_and_memory_types() {
    assert_eq!(iso_date("02/14/2025").as_deref(), Some("2025-02-14"));
    assert_eq!(iso_date(" 01/02/2026 ").as_deref(), Some("2026-01-02"));
    for bad in [
        "",
        "02/14/25",
        "2025-02-14",
        "13/01/2024",
        "00/10/2024",
        "1/2/2024",
        "12/32/2024",
        "aa/bb/cccc",
    ] {
        assert_eq!(iso_date(bad), None, "{bad:?}");
    }
    assert_eq!(memory_type(0x22), Some("DDR5"));
    assert_eq!(memory_type(0x1A), Some("DDR4"));
    assert_eq!(memory_type(0x02), None);
}

#[test]
fn smbios_items_survive_arbitrary_structures() {
    check("inventory-smbios-arbitrary", 5000, |rng, _| {
        let n = rng.below(6) as usize;
        let mut structures = Vec::new();
        for _ in 0..n {
            let kind = [BIOS, BASEBOARD, PROCESSOR, MEMORY_DEVICE][rng.below(4) as usize];
            let len = 4 + rng.below(0x60) as usize;
            let mut s = structure(kind, len, &[], &[]);
            let body = rng.bytes(len - 4);
            s.formatted[4..].copy_from_slice(&body);
            let strings = rng.below(6) as usize;
            for _ in 0..strings {
                let l = rng.below(12) as usize;
                s.strings
                    .push(String::from_utf8_lossy(&rng.bytes(l)).into_owned());
            }
            structures.push(s);
        }
        let i = items(&table(structures));
        if i.iter().any(|(k, v)| {
            !perfy_model::inventory::is_valid_key(k) || !perfy_model::inventory::is_valid_value(v)
        }) {
            return Err("invalid item".to_owned());
        }
        Ok(())
    });
}

/// On any Windows 11 PC, every platform key the advice reads is in the snapshot, or the item that says why
/// it is not (`<source>.error`, or `not_available.<key>` for facts another component reads).
#[test]
fn os_platform_keys_are_present_or_explained() {
    let s = crate::inventory::snapshot(Timestamp::from_secs(0));
    let explained = |key: &str, why: &str| {
        assert!(
            s.get(key).is_some() || s.get(why).is_some(),
            "neither {key} nor {why} in the snapshot"
        );
    };
    for key in [
        "bios.vendor",
        "bios.version",
        "bios.date",
        "board.product",
        "cpu.name",
        "memory.count",
    ] {
        explained(key, "smbios.error");
    }
    let n: usize = s.get("memory.count").map_or(0, |n| n.parse().unwrap());
    for i in 0..n {
        explained(&format!("memory.{i}.size"), "smbios.error");
    }
    explained("cpu.microcode", "microcode.error");
    explained("power.plan", "power.error");
    explained("x3d.service", "x3d.error");
    explained("x3d.driver", "x3d.error");
    explained("vbs.state", "vbs.error");
    explained("hvci.state", "vbs.error");
    let gpus: usize = s.get("gpu.count").map_or(0, |n| n.parse().unwrap());
    for i in 0..gpus {
        explained(&format!("gpu.{i}.kind"), "gpu.error");
    }
    explained("game_mode", "not_available.game_mode");
    explained("bitlocker.c", "not_available.bitlocker");
}

#[test]
fn agent_facts_are_marked_never_written_as_placeholder_values() {
    let mut f = Facts::default();
    agent_facts(&mut f);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    let keys: Vec<&str> = s.items().iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, ["not_available.bitlocker", "not_available.game_mode"]);
    assert!(
        s.get("game_mode").is_none(),
        "D5 would read a placeholder as off"
    );
    assert!(
        s.items().iter().all(|i| !i.key.starts_with("bitlocker.")),
        "D1 takes any bitlocker.* key as the BitLocker state"
    );
    // LUI-29: the reason is shown in the inventory; it names the agent, never a milestone id.
    assert!(
        s.items()
            .iter()
            .all(|i| i.value.ends_with("read by the agent") && !i.value.contains("(M"))
    );
}

fn vbs_of(options: u32, vbs: Option<bool>, hvci: Option<bool>) -> (String, String) {
    let mut f = Facts::default();
    vbs_items(&mut f, options, vbs, hvci);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    (
        s.get("vbs.state").unwrap().to_owned(),
        s.get("hvci.state").unwrap().to_owned(),
    )
}

#[test]
fn vbs_and_hvci_states_come_from_the_code_integrity_options() {
    let pair = |o, v, h| {
        let (a, b) = vbs_of(o, v, h);
        format!("{a} / {b}")
    };
    // 0x0000F401: VBS and HVCI running (Win32_DeviceGuard: VBS status 2, service 2 running).
    assert_eq!(pair(0xF401, Some(true), Some(true)), "running / running");
    assert_eq!(pair(0x2001, Some(true), Some(false)), "running / off");
    assert_eq!(pair(0x2C01, Some(true), Some(true)), "running / audit");
    assert_eq!(
        pair(0x0001, Some(true), Some(true)),
        "configured, not running / configured, not running"
    );
    assert_eq!(
        pair(0x0001, Some(false), Some(true)),
        "configured, not running / configured, not running",
        "HVCI enables VBS"
    );
    assert_eq!(pair(0x0001, Some(false), Some(false)), "off / off");
    assert_eq!(pair(0x0001, None, None), "not running / not running");
}

fn svc(state: u32, start: u32) -> ServiceConfig {
    ServiceConfig {
        image_path: r"\SystemRoot\System32\drivers\example.sys".to_owned(),
        start_type: start,
        kind: 1,
        state,
    }
}

fn x3d_of(
    service: Option<&ServiceConfig>,
    driver: Option<(&ServiceConfig, Option<FileVersion>)>,
) -> Vec<(String, String)> {
    let mut f = Facts::default();
    x3d_items(&mut f, service, driver);
    f.into_snapshot(Timestamp::from_secs(0))
        .items()
        .iter()
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect()
}

#[test]
fn x3d_items_give_the_states_advice_d5_compares() {
    let running = svc(4, 2);
    let driver = svc(4, 3);
    let i = x3d_of(
        Some(&running),
        Some((&driver, Some(FileVersion([1, 0, 0, 12])))),
    );
    let got: Vec<(&str, &str)> = i.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        got,
        [
            ("x3d.driver", "1.0.0.12"),
            ("x3d.driver_state", "running"),
            ("x3d.service", "running"),
            ("x3d.service_start", "automatic"),
        ]
    );
    let i = x3d_of(None, None);
    assert_eq!(get(&i, "x3d.service"), Some("absent"));
    assert_eq!(get(&i, "x3d.driver"), Some("absent"));
    assert_eq!(i.len(), 2);
    let stopped = svc(1, 4);
    let i = x3d_of(Some(&stopped), Some((&stopped, None)));
    assert_eq!(get(&i, "x3d.service"), Some("stopped"));
    assert_eq!(get(&i, "x3d.service_start"), Some("disabled"));
    assert_eq!(get(&i, "x3d.driver"), Some("present"), "version unreadable");
    assert_eq!(get(&i, "x3d.driver_state"), Some("stopped"));
}

#[test]
fn scm_states_and_start_types_are_named() {
    let states: Vec<&str> = (0..=8).map(service_state).collect();
    assert_eq!(
        states,
        [
            "unknown",
            "stopped",
            "start pending",
            "stop pending",
            "running",
            "continue pending",
            "pause pending",
            "paused",
            "unknown"
        ]
    );
    let starts: Vec<&str> = (0..=5).map(start_type).collect();
    assert_eq!(
        starts,
        [
            "boot",
            "system",
            "automatic",
            "manual",
            "disabled",
            "unknown"
        ]
    );
}

fn power_items(scheme: u128) -> Vec<(String, String)> {
    let mut f = Facts::default();
    power_plan_items(&mut f, scheme);
    f.into_snapshot(Timestamp::from_secs(0))
        .items()
        .iter()
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect()
}

#[test]
fn known_power_schemes_are_named_and_others_are_custom_without_their_guid() {
    let balanced = power_items(0x381b4222_f694_41f0_9685_ff5bb260df2e);
    assert_eq!(
        get(&balanced, "power.plan"),
        Some("Balanced"),
        "D5 compares this name"
    );
    assert_eq!(
        get(&balanced, "power.plan_guid"),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    let amd = power_items(0x9897998c_92de_4669_853f_b7cd3ecb2790);
    assert_eq!(get(&amd, "power.plan"), Some("AMD Ryzen Balanced"));
    let copy = power_items(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
    assert_eq!(copy, [("power.plan".to_owned(), "custom".to_owned())]);
    for (g, name) in SCHEMES {
        assert_eq!(get(&power_items(g), "power.plan"), Some(name));
    }
}

#[test]
fn microcode_revisions_decode_the_amd_and_intel_layouts() {
    assert_eq!(
        microcode_revision(&[0x27, 0x40, 0x40, 0x0B]),
        Some(0x0B40_4027),
        "AMD, measured here"
    );
    assert_eq!(
        microcode_revision(&[0x27, 0x40, 0x40, 0x0B, 0, 0, 0, 0]),
        Some(0x0B40_4027),
        "low half"
    );
    assert_eq!(
        microcode_revision(&[0, 0, 0, 0, 0x2B, 0x01, 0, 0]),
        Some(0x12B),
        "Intel keeps the revision in the high half"
    );
    for bad in [
        &[][..],
        &[1, 2, 3],
        &[0, 0, 0, 0],
        &[0; 8],
        &[1, 0, 0, 0, 1, 0, 0, 0],
        &[1; 16],
    ] {
        assert_eq!(microcode_revision(bad), None, "{bad:?}");
    }
}

#[test]
fn os_microcode_is_written_as_the_patch_level_advice_d1_parses() {
    let mut f = Facts::default();
    microcode(&mut f);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    if let Some(v) = s.get("cpu.microcode") {
        assert!(v.len() == 10 && v.starts_with("0x"), "{v}");
        assert!(
            v[2..]
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        );
    } else {
        assert!(s.get("microcode.error").is_some());
    }
}

/// The facts of a fixture layout (crates/perfy-collect/tests/fixtures/cpu, cpu-support.md §8.1).
fn fixture_facts(name: &str) -> perfy_model::inventory::Snapshot {
    use crate::providers::cpu::{Layout, fixture::Fixture};
    let f = Fixture::load(name);
    let t = f.topology();
    let mut facts = Facts::default();
    identity_items(&mut facts, &f.identity);
    layout_items(&mut facts, &Layout::from_topology(&t).unwrap(), &t);
    facts.into_snapshot(Timestamp::from_secs(0))
}

/// §5.2: family, model and stepping as `0x` and upper-case hex digits without padding; the vendor as read.
#[test]
fn the_cpuid_identity_is_written_in_hexadecimal() {
    let s = fixture_facts("i9-13900k");
    assert_eq!(s.get("cpu.vendor"), Some("GenuineIntel"));
    assert_eq!(s.get("cpu.family"), Some("0x6"));
    assert_eq!(s.get("cpu.model"), Some("0xB7"));
    assert_eq!(s.get("cpu.stepping"), Some("0x1"));
    assert_eq!(
        fixture_facts("ryzen-9-9950x3d").get("cpu.family"),
        Some("0x1A")
    );
    assert_eq!(hex_fact(0), "0x0");
    assert_eq!(hex_fact(u32::MAX), "0xFFFFFFFF");
}

/// A vendor string of NULs or blanks gives no `cpu.vendor`; a control character is replaced, never stored.
#[test]
fn an_empty_or_odd_vendor_string_is_not_trusted() {
    let id = |vendor: &str| perfy_win::cpu::CpuIdentity {
        vendor: vendor.to_owned(),
        family: 0x19,
        model: 0x61,
        stepping: 2,
    };
    let mut f = Facts::default();
    identity_items(&mut f, &id("\0\0\0\0  \0\0\0\0\0\0"));
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("cpu.vendor"), None);
    assert_eq!(s.get("cpu.model"), Some("0x61"));
    let mut f = Facts::default();
    identity_items(&mut f, &id("Auth\u{1}enticAMD\0"));
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("cpu.vendor"), Some("Auth enticAMD"));
}

/// §5.2 on the hybrid fixture: P-cores and four E-core clusters with their class, counts and caches.
#[test]
fn hybrid_groups_carry_their_kind_class_counts_and_caches() {
    let s = fixture_facts("i9-13900k");
    assert_eq!(s.get("cpu.pkg0.ccd0.kind"), Some("p_cores"));
    assert_eq!(s.get("cpu.pkg0.ccd0.efficiency_class"), Some("1"));
    assert_eq!(s.get("cpu.pkg0.ccd0.cores"), Some("8"));
    assert_eq!(s.get("cpu.pkg0.ccd0.lps"), Some("16"));
    assert_eq!(s.get("cpu.pkg0.ccd0.l2_bytes"), Some("2097152"));
    assert_eq!(s.get("cpu.pkg0.ccd4.kind"), Some("e_cluster"));
    assert_eq!(s.get("cpu.pkg0.ccd4.efficiency_class"), Some("0"));
    assert_eq!(s.get("cpu.pkg0.ccd4.cores"), Some("4"));
    assert_eq!(s.get("cpu.pkg0.ccd4.lps"), Some("4"));
    assert_eq!(s.get("cpu.pkg0.ccd4.l2_bytes"), Some("4194304"));
    assert_eq!(s.get("cpu.pkg0.ccd4.l3_bytes"), Some("37748736"));
    assert_eq!(s.get("cpu.hybrid"), Some("yes"));
    assert_eq!(s.get("cpu.smt"), Some("yes"));
    let arrow = fixture_facts("core-ultra-9-285k");
    assert_eq!(arrow.get("cpu.smt"), Some("no"));
    assert_eq!(arrow.get("cpu.pkg0.ccd0.lps"), Some("8"));
}

/// The other kinds: `ccd` on a part with two dies, `cores` for the only group of a package.
#[test]
fn single_class_groups_are_ccds_or_the_only_group() {
    let s = fixture_facts("ryzen-9-7950x");
    assert_eq!(s.get("cpu.pkg0.ccd1.kind"), Some("ccd"));
    assert_eq!(s.get("cpu.hybrid"), Some("no"));
    for name in [
        "i5-12400",
        "ryzen-7-7700x",
        "ryzen-7-9800x3d",
        "ryzen-5-8600g",
    ] {
        let s = fixture_facts(name);
        assert_eq!(s.get("cpu.pkg0.ccd0.kind"), Some("cores"), "{name}");
        assert_eq!(s.get("cpu.pkg0.ccd1.kind"), None, "{name}");
    }
    assert_eq!(
        fixture_facts("ryzen-7-9800x3d").get("cpu.pkg0.ccd0.l3_bytes"),
        Some("100663296")
    );
}

/// X3D-PLACEMENT: one decimal L3 item per CCD with a known size; a missing cache record gives no cache item and
/// leaves the other facts (a normal state, AGENTS.md §15).
#[test]
fn l3_sizes_are_written_per_ccd_entity_and_missing_caches_give_no_item() {
    use crate::providers::cpu::{Layout, fixture::Fixture};
    let s = fixture_facts("ryzen-9-9950x3d");
    assert_eq!(s.get("cpu.pkg0.ccd0.l3_bytes"), Some("100663296"));
    assert_eq!(s.get("cpu.pkg0.ccd1.l3_bytes"), Some("33554432"));
    let mut t = Fixture::load("ryzen-9-9950x3d").topology();
    t.caches
        .retain(|c| !(c.level == 3 && c.size_bytes == 32 << 20));
    for c in &mut t.caches {
        if c.level == 2 {
            c.size_bytes = 0;
        }
    }
    let mut f = Facts::default();
    layout_items(&mut f, &Layout::from_topology(&t).unwrap(), &t);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("cpu.pkg0.ccd0.l3_bytes"), Some("100663296"));
    assert_eq!(s.get("cpu.pkg0.ccd1.l3_bytes"), None);
    assert_eq!(
        s.get("cpu.pkg0.ccd0.l2_bytes"),
        None,
        "a zero size is unknown"
    );
    assert_eq!(s.get("cpu.pkg0.ccd1.kind"), Some("ccd"));
}

#[test]
fn os_the_cpu_identity_and_every_group_or_an_error_are_written() {
    let mut f = Facts::default();
    cpu_topology(&mut f);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    let family = s.get("cpu.family").unwrap();
    assert!(family.starts_with("0x"), "{family}");
    let kinds = s
        .items()
        .iter()
        .filter(|i| i.key.ends_with(".kind"))
        .count();
    let sizes: Vec<u64> = s
        .items()
        .iter()
        .filter(|i| i.key.ends_with(".l3_bytes"))
        .map(|i| i.value.parse().unwrap())
        .collect();
    assert!(
        (kinds > 0 && sizes.iter().all(|&b| b >= 1 << 20)) || s.get("l3.error").is_some(),
        "{:?}",
        s.items()
    );
}

/// This machine (9950X3D): AMD family 1Ah model 44h; two CCDs, CCD0 with the 96 MiB V-Cache L3, CCD1 32 MiB; SMT,
/// one class.
#[test]
fn hw_this_machines_cpu_facts() {
    let mut f = Facts::default();
    cpu_topology(&mut f);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("cpu.vendor"), Some("AuthenticAMD"));
    assert_eq!(s.get("cpu.family"), Some("0x1A"));
    assert_eq!(s.get("cpu.model"), Some("0x44"));
    assert_eq!(s.get("cpu.pkg0.ccd0.l3_bytes"), Some("100663296"));
    assert_eq!(s.get("cpu.pkg0.ccd1.l3_bytes"), Some("33554432"));
    for c in 0..2 {
        assert_eq!(s.get(&format!("cpu.pkg0.ccd{c}.kind")), Some("ccd"));
        assert_eq!(s.get(&format!("cpu.pkg0.ccd{c}.cores")), Some("8"));
    }
    assert_eq!(s.get("cpu.hybrid"), Some("no"));
    assert_eq!(s.get("cpu.smt"), Some("yes"));
}

/// Unknown energy-meter channels are listed once, sorted; the AmdPPM names and the Intel PP0 and PP1 are known
/// and give no item.
#[test]
fn unknown_energy_meter_channels_are_listed() {
    let mut f = Facts::default();
    emi_items(
        &mut f,
        &[
            vec![
                "RAPL_Package0_PKG".to_owned(),
                "RAPL_Package0_PSYS".to_owned(),
            ],
            vec![
                "RAPL_Package0_DRAM".to_owned(),
                "RAPL_Package0_PSYS".to_owned(),
                "RAPL_Package0_UNCORE".to_owned(),
            ],
        ],
    );
    let s = f.into_snapshot(Timestamp::from_secs(0));
    // Item 221: DRAM is known (memory power); PSYS and other names are not.
    assert_eq!(
        s.get("emi.unknown_channels"),
        Some("RAPL_Package0_PSYS,RAPL_Package0_UNCORE")
    );
    let mut f = Facts::default();
    emi_items(
        &mut f,
        &[vec![
            "RAPL_Package0_Core0_CORE".to_owned(),
            "RAPL_Package0_PP0".to_owned(),
            "RAPL_Package0_PP1".to_owned(),
        ]],
    );
    assert!(f.items().is_empty());
}

/// This machine (AmdPPM): every channel is known.
#[test]
fn hw_this_machine_has_no_unknown_energy_meter_channel() {
    let mut f = Facts::default();
    emi(&mut f);
    assert!(f.items().is_empty(), "{:?}", f.items());
}

#[test]
fn gpu_kind_follows_the_hybrid_flags_then_the_non_local_budget() {
    // Measured here: discrete RX 9070 0x230B with 45.6 GiB non-local; integrated GPU 0x2303 with none.
    assert_eq!(gpu_kind(Some(0x230B), Some(48_914_337_792)), "discrete");
    assert_eq!(gpu_kind(Some(0x2303), Some(0)), "integrated");
    assert_eq!(
        gpu_kind(Some(0x0021), Some(1 << 30)),
        "integrated",
        "hybrid flag first"
    );
    assert_eq!(
        gpu_kind(Some(0x0011), Some(0)),
        "discrete",
        "hybrid flag first"
    );
    assert_eq!(gpu_kind(None, Some(0)), "integrated");
    assert_eq!(gpu_kind(Some(0x0003), None), "unknown");
    assert_eq!(gpu_kind(None, None), "unknown");
}

/// LAP-05: `system.chassis` is the DSP0134 name of the type 3 chassis type, the lock bit ignored, `type 0xNN` for
/// the others; no string of the type 3 structure (manufacturer, version, serial, asset tag) reaches a fact.
#[test]
fn the_chassis_type_is_named_and_its_strings_never_read() {
    for (byte, name) in [
        (0x03, "desktop"),
        (0x83, "desktop"),
        (0x09, "laptop"),
        (0x0A, "notebook"),
        (0x0D, "all_in_one"),
        (0x1E, "tablet"),
        (0x1F, "convertible"),
        (0x20, "detachable"),
        (0x23, "mini_pc"),
        (0x07, "type 0x07"),
        (0x00, "type 0x00"),
        (0xFF, "type 0x7F"),
    ] {
        assert_eq!(chassis_name(byte), name, "{byte:#x}");
    }
    let enclosure = structure(
        3,
        0x15,
        &[
            (0x04, &[1]),
            (0x05, &[0x89]),
            (0x06, &[2]),
            (0x07, &[3]),
            (0x08, &[4]),
        ],
        &["Maker Inc", "1.0", "SERIAL-123", "ASSET-9"],
    );
    let mut f = Facts::default();
    smbios_items(&mut f, &table(vec![enclosure]));
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("system.chassis"), Some("laptop"));
    assert!(
        s.items()
            .iter()
            .all(|i| !["Maker Inc", "SERIAL", "ASSET", "1.0"]
                .iter()
                .any(|t| i.value.contains(t))),
        "{:?}",
        s.items()
    );
    for t in [table(Vec::new()), table(vec![structure(3, 0x05, &[], &[])])] {
        let mut f = Facts::default();
        smbios_items(&mut f, &t);
        assert_eq!(
            f.into_snapshot(Timestamp::from_secs(0))
                .get("system.chassis"),
            None
        );
    }
}

// --- PG-02 item 1: the Windows version facts ------------------------------------------------------------------

fn os_snapshot(v: &OsValues) -> Snapshot {
    let mut f = Facts::default();
    os_items(&mut f, v);
    f.into_snapshot(Timestamp::from_secs(0))
}

/// The reference desktop's values: the build with its update revision, the version and the edition.
fn desktop_os() -> OsValues {
    OsValues {
        build_number: Some("26200".to_owned()),
        ubr: Some(7462),
        display_version: Some("25H2".to_owned()),
        edition: Some("Professional".to_owned()),
        rtl_build: Some(26200),
    }
}

#[test]
fn the_windows_version_facts_come_from_the_registry_values() {
    let s = os_snapshot(&desktop_os());
    assert_eq!(s.get("os.build"), Some("26200.7462"));
    assert_eq!(s.get("os.version"), Some("25H2"));
    assert_eq!(s.get("os.edition"), Some("Professional"));
    assert_eq!(s.items().len(), 3, "never ProductName or anything else");
}

/// The build falls back to `RtlGetVersion`'s when the registry's is missing, not a number or different (then
/// without the update revision, which belongs to the registry's build); missing or blank texts give no fact.
#[test]
fn the_build_falls_back_to_rtl_get_version_and_missing_values_give_no_fact() {
    let differs = OsValues {
        build_number: Some("26100".to_owned()),
        ..desktop_os()
    };
    assert_eq!(os_snapshot(&differs).get("os.build"), Some("26200"));
    for bad in [
        None,
        Some(""),
        Some("26200x"),
        Some("-1"),
        Some("99999999999"),
    ] {
        let v = OsValues {
            build_number: bad.map(str::to_owned),
            ..desktop_os()
        };
        assert_eq!(os_snapshot(&v).get("os.build"), Some("26200"), "{bad:?}");
    }
    let no_ubr = OsValues {
        ubr: None,
        ..desktop_os()
    };
    assert_eq!(os_snapshot(&no_ubr).get("os.build"), Some("26200"));
    let only_registry = OsValues {
        rtl_build: None,
        ..desktop_os()
    };
    assert_eq!(
        os_snapshot(&only_registry).get("os.build"),
        Some("26200.7462")
    );
    let blank = OsValues {
        display_version: Some("   ".to_owned()),
        edition: None,
        ..desktop_os()
    };
    let s = os_snapshot(&blank);
    assert_eq!((s.get("os.version"), s.get("os.edition")), (None, None));
    assert!(os_snapshot(&OsValues::default()).items().is_empty());
}

/// AGENTS.md section 15: 1 KiB values and control or bidirectional characters are escaped and cut to 64 bytes, never
/// a panic.
#[test]
fn hostile_version_texts_are_escaped_and_bounded() {
    let v = OsValues {
        display_version: Some("2\u{202e}5H2\u{7}".to_owned()),
        edition: Some("E".repeat(1024)),
        ..desktop_os()
    };
    let s = os_snapshot(&v);
    let version = s.get("os.version").unwrap();
    assert!(
        !version.contains('\u{202e}') && !version.contains('\u{7}'),
        "{version:?}"
    );
    assert!(s.get("os.edition").unwrap().len() <= OS_TEXT_BYTES);
}

/// Valid on any Windows 11 PC: `os.build` starts with `RtlGetVersion`'s build, and the version and edition are
/// read without privileges.
#[test]
fn os_the_windows_build_starts_with_rtl_get_versions() {
    let mut f = Facts::default();
    os_version(&mut f);
    let s = f.into_snapshot(Timestamp::from_secs(0));
    let build = perfy_win::nt::os_version().unwrap().build.to_string();
    let fact = s.get("os.build").unwrap();
    assert!(
        fact == build || fact.starts_with(&format!("{build}.")),
        "{fact} {build}"
    );
    assert!(s.get("os.edition").is_some());
}

/// AGENTS.md section 15: with the registry key absent, the build comes from `RtlGetVersion` alone and nothing else
/// is written; the snapshot completes.
#[test]
fn os_the_windows_facts_survive_an_absent_registry_key() {
    let v = os_values(r"SOFTWARE\Perfy-test-0b9f4c2e\Absent");
    assert_eq!(
        (
            v.build_number.as_deref(),
            v.ubr,
            v.display_version.as_deref(),
            v.edition.as_deref()
        ),
        (None, None, None, None)
    );
    let s = os_snapshot(&v);
    assert!(s.get("os.build").is_some());
    assert_eq!((s.get("os.version"), s.get("os.edition")), (None, None));
}
