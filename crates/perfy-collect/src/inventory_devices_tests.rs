#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;

fn snapshot(f: Facts) -> Snapshot {
    f.into_snapshot(Timestamp::from_secs(0))
}

/// The facts as `key = value` text, in key order.
fn lines(f: Facts) -> Vec<String> {
    snapshot(f)
        .items()
        .iter()
        .map(|i| format!("{} = {}", i.key, i.value))
        .collect()
}

fn platform_device(
    role: PlatformRole,
    ids: (u16, u16),
    revision: Option<u8>,
    name: Option<&str>,
    at: (u32, u32),
) -> PlatformDevice {
    PlatformDevice {
        role,
        vendor: ids.0,
        device: ids.1,
        revision,
        name: name.map(str::to_owned),
        bus: Some(at.0),
        address: Some(at.1),
    }
}

fn usb_device(vendor: u16, product: u16, name: Option<&str>, bus_reported: bool) -> UsbDevice {
    UsbDevice {
        vendor,
        product,
        name: name.map(str::to_owned),
        bus_reported,
        hid: true,
    }
}

// --- platform PCI devices (HRS-6) ----------------------------------------------------------------------------

/// The format of every platform fact: role, upper-case `VVVV:DDDD`, `0xRR` and the description.
#[test]
fn a_chipset_gives_its_role_id_revision_and_name() {
    let read: PlatformRead = Ok(vec![
        Ok(platform_device(
            PlatformRole::Smbus,
            (0x1022, 0x790b),
            Some(0x61),
            Some("SM Bus Controller"),
            (0, 0x0014_0000),
        )),
        Ok(platform_device(
            PlatformRole::Host,
            (0x1022, 0x14d8),
            Some(0x00),
            Some("PCI standard host CPU bridge"),
            (0, 0),
        )),
        Ok(platform_device(
            PlatformRole::Isa,
            (0x1022, 0x790e),
            Some(0x51),
            Some("PCI standard ISA bridge"),
            (0, 0x0014_0003),
        )),
    ]);
    let mut f = Facts::default();
    platform_items(&mut f, &read);
    assert_eq!(
        lines(f),
        [
            "platform.0.id = 1022:14D8",
            "platform.0.name = PCI standard host CPU bridge",
            "platform.0.rev = 0x00",
            "platform.0.role = host",
            "platform.1.id = 1022:790E",
            "platform.1.name = PCI standard ISA bridge",
            "platform.1.rev = 0x51",
            "platform.1.role = isa",
            "platform.2.id = 1022:790B",
            "platform.2.name = SM Bus Controller",
            "platform.2.rev = 0x61",
            "platform.2.role = smbus",
            "platform.count = 3",
        ]
    );
}

#[test]
fn a_device_without_a_revision_or_a_name_gives_only_its_role_and_id() {
    let read: PlatformRead = Ok(vec![Ok(platform_device(
        PlatformRole::Isa,
        (0x8086, 0x7a04),
        None,
        None,
        (0, 0),
    ))]);
    let mut f = Facts::default();
    platform_items(&mut f, &read);
    assert_eq!(
        lines(f),
        [
            "platform.0.id = 8086:7A04",
            "platform.0.role = isa",
            "platform.count = 1"
        ]
    );
}

/// At most eight devices, with places for each role: a chipset with many host-bridge functions does not push the
/// ISA bridge and the SMBus controller out, and a repeated role, ID and revision is listed once.
#[test]
fn the_list_is_capped_by_role_and_deduplicated() {
    let mut devices: Vec<Result<PlatformDevice, String>> = Vec::new();
    for i in 0..20u16 {
        devices.push(Ok(platform_device(
            PlatformRole::Host,
            (0x1022, 0x1400 + i),
            Some(0),
            Some("host"),
            (0, u32::from(i)),
        )));
    }
    // The same host bridge twice more.
    for _ in 0..2 {
        devices.push(Ok(platform_device(
            PlatformRole::Host,
            (0x1022, 0x1400),
            Some(0),
            Some("host"),
            (1, 0),
        )));
    }
    for i in 0..5u16 {
        devices.push(Ok(platform_device(
            PlatformRole::Isa,
            (0x8086, 0x7000 + i),
            None,
            None,
            (0, 0x0014_0000 + u32::from(i)),
        )));
        devices.push(Ok(platform_device(
            PlatformRole::Smbus,
            (0x8086, 0x7100 + i),
            None,
            None,
            (0, 0x0015_0000 + u32::from(i)),
        )));
    }
    let mut f = Facts::default();
    platform_items(&mut f, &Ok(devices));
    let s = snapshot(f);
    assert_eq!(s.get("platform.count"), Some("8"));
    assert_eq!(
        s.get("platform.more"),
        Some("22"),
        "30 distinct devices found, 8 listed"
    );
    let roles: Vec<&str> = (0..8)
        .map(|i| s.get(&format!("platform.{i}.role")).unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "host", "host", "host", "host", "isa", "isa", "smbus", "smbus"
        ]
    );
    assert_eq!(s.get("platform.8.role"), None);
    // The host bridges kept are the first by location.
    assert_eq!(s.get("platform.0.id"), Some("1022:1400"));
    assert_eq!(s.get("platform.3.id"), Some("1022:1403"));
}

/// The listing order does not depend on the order of enumeration.
#[test]
fn the_order_follows_the_location_not_the_enumeration() {
    let a = platform_device(PlatformRole::Host, (1, 1), None, None, (0, 0));
    let b = platform_device(PlatformRole::Host, (2, 2), None, None, (0, 0x0001_0000));
    let c = platform_device(PlatformRole::Host, (3, 3), None, None, (2, 0));
    let first: PlatformRead = Ok(vec![Ok(c.clone()), Ok(a.clone()), Ok(b.clone())]);
    let second: PlatformRead = Ok(vec![Ok(b), Ok(c), Ok(a)]);
    let (mut f1, mut f2) = (Facts::default(), Facts::default());
    platform_items(&mut f1, &first);
    platform_items(&mut f2, &second);
    assert_eq!(lines(f1), lines(f2));
}

/// AGENTS.md section 15: the listing failed (no device tree): only `platform.error`, no count, and the rest of the
/// snapshot is unchanged.
#[test]
fn a_failed_listing_gives_an_error_and_no_count() {
    let mut f = Facts::default();
    f.put("before", "kept");
    platform_items(&mut f, &Err("CM_Get_Device_ID_ListW failed".to_owned()));
    f.put("after", "kept");
    assert_eq!(
        lines(f),
        [
            "after = kept",
            "before = kept",
            "platform.error = CM_Get_Device_ID_ListW failed"
        ]
    );
}

/// One device that cannot be read gives the error and costs only itself.
#[test]
fn a_device_that_cannot_be_read_costs_only_itself() {
    let read: PlatformRead = Ok(vec![
        Err("CM_Get_DevNode_PropertyW failed".to_owned()),
        Ok(platform_device(
            PlatformRole::Host,
            (0x8086, 0x1234),
            Some(1),
            Some("Host"),
            (0, 0),
        )),
        Err("CM_Locate_DevNodeW failed".to_owned()),
    ]);
    let mut f = Facts::default();
    platform_items(&mut f, &read);
    let s = snapshot(f);
    assert_eq!(s.get("platform.count"), Some("1"));
    assert_eq!(s.get("platform.0.id"), Some("8086:1234"));
    assert_eq!(
        s.get("platform.error"),
        Some("CM_Get_DevNode_PropertyW failed (and 1 more)")
    );
}

/// No platform device at all (a virtual machine): a count of zero, no error.
#[test]
fn no_platform_device_gives_a_count_of_zero() {
    let mut f = Facts::default();
    platform_items(&mut f, &Ok(Vec::new()));
    assert_eq!(lines(f), ["platform.count = 0"]);
}

/// Garbage in a device description: control characters are removed, white space is collapsed, the length is cut,
/// nothing panics.
#[test]
fn a_garbage_name_is_cleaned_and_cut() {
    let long = "Z".repeat(5000);
    let raw = [
        "Host\u{7}bridge\u{0}\u{1b}[31m",
        "   \t\r\n ",
        "\u{7}\u{8}\u{0}",
        "A\u{202e}B\u{200b}C",
        "tab\tand\nnewline  and   spaces",
        long.as_str(),
        "\u{ffff}\u{fffe}",
    ];
    let read: PlatformRead = Ok(raw
        .iter()
        .enumerate()
        .map(|(i, name)| {
            Ok(platform_device(
                PlatformRole::Host,
                (0x1000, u16::try_from(i).unwrap()),
                None,
                Some(name),
                (0, u32::try_from(i).unwrap()),
            ))
        })
        .collect());
    let mut f = Facts::default();
    platform_items(&mut f, &read);
    let s = snapshot(f);
    // The first four of the seven (the places of the role).
    assert_eq!(s.get("platform.0.name"), Some("Hostbridge[31m"));
    assert_eq!(s.get("platform.1.name"), None, "white space only");
    assert_eq!(s.get("platform.2.name"), None, "control characters only");
    let all: Vec<&str> = s.items().iter().map(|i| i.value.as_str()).collect();
    assert!(all.iter().all(|v| !v.chars().any(char::is_control)));
    assert!(all.iter().all(|v| v.len() <= NAME_BYTES));
}

#[test]
fn clean_names_are_bounded_visible_text() {
    assert_eq!(
        clean_name("PCI standard host CPU bridge").as_deref(),
        Some("PCI standard host CPU bridge")
    );
    assert_eq!(clean_name("  a \t b\n c ").as_deref(), Some("a b c"));
    assert_eq!(clean_name(""), None);
    assert_eq!(clean_name("\u{7}\u{0}"), None);
    let cut = clean_name(&"x".repeat(1000)).unwrap();
    assert!(cut.len() <= NAME_BYTES, "{}", cut.len());
    assert!(cut.ends_with('\u{2026}'));
    // A format character that could reorder text is escaped, not written.
    let bidi = clean_name("A\u{202e}B").unwrap();
    assert!(!bidi.contains('\u{202e}'), "{bidi}");
    perfy_testkit::check("clean-name-arbitrary", 5_000, |rng, _| {
        let n = rng.below(300) as usize;
        let s: String = (0..n)
            .map(|_| char::from_u32(rng.below(0x3000) as u32).unwrap_or('?'))
            .collect();
        match clean_name(&s) {
            Some(c) if c.len() > NAME_BYTES || c.chars().any(char::is_control) => {
                Err(format!("{s:?} gave {c:?}"))
            }
            _ => Ok(()),
        }
    });
}

// --- USB devices (HRS-7) -----------------------------------------------------------------------------------

#[test]
fn the_list_holds_the_makers_vendor_ids_confirmed_in_the_public_list() {
    let vendors: Vec<u16> = MAKERS.iter().map(|m| m.vendor).collect();
    assert_eq!(
        vendors,
        [
            0x0414, 0x048D, 0x0B05, 0x1462, 0x1B1C, 0x1E71, 0x2433, 0x2516, 0x264A
        ]
    );
    let mut sorted = vendors.clone();
    sorted.dedup();
    assert_eq!(sorted.len(), MAKERS.len(), "each vendor once");
    assert!(MAKERS.iter().all(|m| !m.name.is_empty()));
    for (vendor, product, listed) in [
        (0x1E71, 0x2007, true),
        (0x1B1C, 0x0C32, true),
        (0x264A, 0x0000, true),
        (0x048D, 0x8297, true),
        (0x048D, 0x5702, true),
        (0x048D, 0x8910, false),
        (0x048D, 0x0000, false),
        (0x046D, 0xC52B, false),
        (0x8086, 0x0B63, false),
        (0x0000, 0x0000, false),
        (0xFFFF, 0xFFFF, false),
    ] {
        assert_eq!(
            is_listed(vendor, product),
            listed,
            "{vendor:04X}:{product:04X}"
        );
    }
}

#[test]
fn a_cooler_gives_its_id_and_name() {
    let read: UsbRead = Ok(vec![
        Ok(usb_device(0x1E71, 0x2007, Some("NZXT Kraken"), true)),
        Ok(usb_device(0x1b1c, 0x0c32, Some("Corsair Commander"), true)),
    ]);
    let mut f = Facts::default();
    usb_items(&mut f, &read);
    assert_eq!(
        lines(f),
        [
            "usb.0.id = 1B1C:0C32",
            "usb.0.name = Corsair Commander",
            "usb.1.id = 1E71:2007",
            "usb.1.name = NZXT Kraken",
            "usb.count = 2",
        ]
    );
}

/// Only makers of the list count, even if the reader returned others: a mouse, a keyboard and a flash drive are not
/// written, whatever their names say.
#[test]
fn devices_of_other_vendors_are_never_written() {
    let read: UsbRead = Ok(vec![
        Ok(usb_device(0x046D, 0xC52B, Some("Logitech Receiver"), true)),
        Ok(usb_device(0x048D, 0x8910, Some("ITE Device"), true)),
        Ok(usb_device(0x0781, 0x5581, Some("SanDisk Ultra"), true)),
        Ok(usb_device(0x1E71, 0x2007, Some("NZXT Kraken"), true)),
    ]);
    let mut f = Facts::default();
    usb_items(&mut f, &read);
    let out = lines(f);
    assert_eq!(
        out,
        [
            "usb.0.id = 1E71:2007",
            "usb.0.name = NZXT Kraken",
            "usb.count = 1"
        ]
    );
}

/// One entry per ID: the composite device's functions repeat the ID, and the device's own product string beats a
/// function's generic description whichever comes first.
#[test]
fn an_id_is_listed_once_with_the_devices_own_name() {
    for devices in [
        vec![
            usb_device(0x1B1C, 0x1B11, Some("USB Input Device"), false),
            usb_device(0x1B1C, 0x1B11, Some("Corsair K95"), true),
            usb_device(0x1B1C, 0x1B11, Some("USB Input Device"), false),
        ],
        vec![
            usb_device(0x1B1C, 0x1B11, Some("Corsair K95"), true),
            usb_device(0x1B1C, 0x1B11, Some("USB Input Device"), false),
        ],
    ] {
        let mut f = Facts::default();
        usb_items(&mut f, &Ok(devices.into_iter().map(Ok).collect()));
        assert_eq!(
            lines(f),
            [
                "usb.0.id = 1B1C:1B11",
                "usb.0.name = Corsair K95",
                "usb.count = 1"
            ]
        );
    }
}

/// At most sixteen devices, the lowest IDs, whatever the enumeration order.
#[test]
fn the_list_is_capped_at_sixteen_in_id_order() {
    let devices: Vec<Result<UsbDevice, String>> = (0..40u16)
        .rev()
        .map(|p| Ok(usb_device(0x1B1C, 0x1000 + p, None, false)))
        .collect();
    let mut f = Facts::default();
    usb_items(&mut f, &Ok(devices));
    let s = snapshot(f);
    assert_eq!(s.get("usb.count"), Some("16"));
    assert_eq!(s.get("usb.more"), Some("24"), "40 found, 16 listed");
    assert_eq!(s.get("usb.0.id"), Some("1B1C:1000"));
    assert_eq!(s.get("usb.15.id"), Some("1B1C:100F"));
    assert_eq!(s.get("usb.16.id"), None);
    assert_eq!(s.get("usb.0.name"), None, "no name read");
}

#[test]
fn no_cooler_gives_a_count_of_zero() {
    let mut f = Facts::default();
    usb_items(&mut f, &Ok(Vec::new()));
    assert_eq!(lines(f), ["usb.count = 0"]);
}

#[test]
fn a_failed_usb_listing_gives_an_error_and_keeps_the_rest() {
    let mut f = Facts::default();
    f.put("before", "kept");
    usb_items(&mut f, &Err("CM_Get_Device_ID_ListW failed".to_owned()));
    f.put("after", "kept");
    assert_eq!(
        lines(f),
        [
            "after = kept",
            "before = kept",
            "usb.error = CM_Get_Device_ID_ListW failed"
        ]
    );
}

#[test]
fn a_usb_device_that_cannot_be_read_costs_only_itself() {
    let read: UsbRead = Ok(vec![
        Err("CM_Get_DevNode_PropertyW failed".to_owned()),
        Ok(usb_device(0x2516, 0x0001, Some("Cooler Master"), true)),
    ]);
    let mut f = Facts::default();
    usb_items(&mut f, &read);
    assert_eq!(
        lines(f),
        [
            "usb.0.id = 2516:0001",
            "usb.0.name = Cooler Master",
            "usb.count = 1",
            "usb.error = CM_Get_DevNode_PropertyW failed",
        ]
    );
}

/// A garbage product string never reaches the facts as it is: no control character, bounded.
#[test]
fn a_garbage_usb_name_is_cleaned_and_cut() {
    let long = "N".repeat(3000);
    let read: UsbRead = Ok(vec![
        Ok(usb_device(
            0x1B1C,
            1,
            Some("Core\u{7}\u{0}\nHub  \u{1b}[0m"),
            true,
        )),
        Ok(usb_device(0x1B1C, 2, Some("\u{7}"), true)),
        Ok(usb_device(0x1B1C, 3, Some(&long), true)),
        Ok(usb_device(0x1B1C, 4, Some("\u{202e}evil"), true)),
    ]);
    let mut f = Facts::default();
    usb_items(&mut f, &read);
    let s = snapshot(f);
    assert_eq!(s.get("usb.0.name"), Some("Core Hub [0m"));
    assert_eq!(s.get("usb.1.name"), None);
    assert!(s.get("usb.2.name").unwrap().len() <= NAME_BYTES);
    assert!(!s.get("usb.3.name").unwrap().contains('\u{202e}'));
    assert!(
        s.items()
            .iter()
            .all(|i| !i.value.chars().any(char::is_control))
    );
}

/// Nothing a serial number could be in: the facts of any USB read hold only the keys `usb.count`, `usb.N.id`,
/// `usb.N.name` and `usb.error`, and an ID is two four-digit hexadecimal numbers.
#[test]
fn usb_facts_have_only_the_documented_keys_and_formats() {
    perfy_testkit::check("usb-items-arbitrary", 2_000, |rng, _| {
        let devices: Vec<Result<UsbDevice, String>> = (0..rng.below(40))
            .map(|_| {
                if rng.chance(0.1) {
                    return Err("e".to_owned());
                }
                let vendor = if rng.chance(0.7) {
                    MAKERS[rng.below(MAKERS.len() as u64) as usize].vendor
                } else {
                    rng.next_u64() as u16
                };
                let name = rng.chance(0.8).then(|| {
                    let n = rng.below(200) as usize;
                    (0..n)
                        .map(|_| char::from_u32(rng.below(0x300) as u32).unwrap_or('?'))
                        .collect::<String>()
                });
                Ok(UsbDevice {
                    vendor,
                    product: rng.next_u64() as u16,
                    name,
                    bus_reported: rng.chance(0.5),
                    hid: rng.chance(0.8),
                })
            })
            .collect();
        let mut f = Facts::default();
        usb_items(&mut f, &Ok(devices));
        let s = snapshot(f);
        let count: usize = s
            .get("usb.count")
            .and_then(|c| c.parse().ok())
            .ok_or("count")?;
        if count > MAX_USB {
            return Err(format!("{count} devices"));
        }
        for i in s.items() {
            let ok = match i.key.as_str() {
                "usb.count" | "usb.error" | "usb.more" => true,
                k => {
                    let tail = k.rsplit('.').next().unwrap_or("");
                    (k.starts_with("usb.") && tail == "name" && i.value.len() <= NAME_BYTES)
                        || (tail == "id"
                            && i.value.len() == 9
                            && i.value.as_bytes()[4] == b':'
                            && i.value
                                .bytes()
                                .filter(|b| *b != b':')
                                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)))
                }
            };
            if !ok {
                return Err(format!("{} = {}", i.key, i.value));
            }
        }
        Ok(())
    });
}

// --- bounded reads (AGENTS.md section 15) -----------------------------------------------------------------
//
// The tests below share the process-wide places of `PLATFORM_READS` and `USB_READS`: each assumes a process of its
// own, as nextest runs every test.

/// A platform read that blocks is given up after the wait: `platform.error`, and the rest of the snapshot
/// completes.
#[test]
fn a_platform_read_that_blocks_times_out_and_the_snapshot_completes() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let start = std::time::Instant::now();
    let mut f = Facts::default();
    platform_with(&mut f, Duration::from_millis(200), move || {
        let _ = blocked.recv();
        Ok(Vec::new())
    });
    usb_with(&mut f, DEVICE_WAIT, || Ok(Vec::new()));
    f.put("after", "yes");
    let s = snapshot(f);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(s.get("platform.error"), Some("not read within 200 ms"));
    assert_eq!(
        s.get("usb.count"),
        Some("0"),
        "the other source still reads"
    );
    assert_eq!(s.get("after"), Some("yes"));
    drop(release);
}

/// A USB read that panics is caught at its boundary: `usb.error`, and the platform read is unaffected.
#[test]
fn a_usb_read_that_panics_gives_an_error_and_the_rest_continues() {
    let mut f = Facts::default();
    usb_with(&mut f, DEVICE_WAIT, || -> UsbRead {
        panic!("a driver that panics")
    });
    platform_with(&mut f, DEVICE_WAIT, || Ok(Vec::new()));
    let s = snapshot(f);
    assert!(
        s.get("usb.error").unwrap().starts_with("read thread:"),
        "{:?}",
        s.get("usb.error")
    );
    assert_eq!(s.get("platform.count"), Some("0"));
}

/// A stuck USB read holds its own place only: the next snapshot says so, and the platform place is free.
#[test]
fn a_stuck_usb_read_holds_only_the_usb_place() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let mut f = Facts::default();
    usb_with(&mut f, Duration::from_millis(50), move || {
        let _ = blocked.recv();
        Ok(Vec::new())
    });
    let mut g = Facts::default();
    usb_with(&mut g, Duration::from_millis(50), || Ok(Vec::new()));
    platform_with(&mut g, DEVICE_WAIT, || Ok(Vec::new()));
    let (first, second) = (snapshot(f), snapshot(g));
    assert_eq!(first.get("usb.error"), Some("not read within 50 ms"));
    assert_eq!(
        second.get("usb.error"),
        Some("an earlier read is still waiting")
    );
    assert_eq!(second.get("platform.count"), Some("0"));
    drop(release);
}

// --- this PC (valid on any Windows 11 PC) -------------------------------------------------------------------

/// The real reads: the facts are in their formats, the platform list is bounded, and no listed USB device is of a
/// vendor outside the list.
#[test]
fn os_the_real_reads_give_facts_in_their_formats() {
    let mut f = Facts::default();
    platform(&mut f);
    usb(&mut f);
    let s = snapshot(f);
    let count = |key: &str| s.get(key).map(|c| c.parse::<usize>().unwrap());
    assert!(count("platform.count").is_some() || s.get("platform.error").is_some());
    assert!(count("platform.count").unwrap_or(0) <= MAX_PLATFORM);
    assert!(count("usb.count").is_some() || s.get("usb.error").is_some());
    assert!(count("usb.count").unwrap_or(0) <= MAX_USB);
    for i in s.items() {
        assert!(!i.value.chars().any(char::is_control), "{}", i.key);
        if let Some(rest) = i.key.strip_prefix("platform.") {
            if rest.ends_with(".id") {
                assert_eq!(i.value.len(), 9, "{}", i.value);
            }
            if rest.ends_with(".role") {
                assert!(["host", "isa", "smbus"].contains(&i.value.as_str()));
            }
            if rest.ends_with(".rev") {
                assert!(
                    i.value.starts_with("0x") && i.value.len() == 4,
                    "{}",
                    i.value
                );
            }
        }
        if i.key.starts_with("usb.") && i.key.ends_with(".id") {
            let vendor = u16::from_str_radix(&i.value[..4], 16).unwrap();
            let product = u16::from_str_radix(&i.value[5..], 16).unwrap();
            assert!(is_listed(vendor, product), "{}", i.value);
        }
    }
}

// --- review R430 -----------------------------------------------------------------------------------------------

/// R430-F03: a device of a listed maker without a HID interface (a phone, a flash drive, a wireless adapter) is not
/// listed, and its name is not written.
#[test]
fn a_device_of_a_listed_maker_without_a_hid_interface_is_not_listed() {
    let phone = UsbDevice {
        hid: false,
        ..usb_device(0x0B05, 0x7770, Some("Example Phone (MTP)"), true)
    };
    let drive = UsbDevice {
        hid: false,
        ..usb_device(0x1B1C, 0x1A03, Some("Example Flash Drive"), true)
    };
    let cooler = usb_device(0x1E71, 0x2007, Some("Example Cooler"), true);
    let mut f = Facts::default();
    usb_items(&mut f, &Ok(vec![Ok(phone), Ok(drive), Ok(cooler)]));
    assert_eq!(
        lines(f),
        [
            "usb.0.id = 1E71:2007",
            "usb.0.name = Example Cooler",
            "usb.count = 1"
        ]
    );
}

/// R430-F03: a composite device's own node holds the product string and no HID class, and its HID function has the
/// class and no product string: the entry has both, whichever node comes first.
#[test]
fn a_composite_device_is_listed_with_the_hid_flag_of_a_function_and_the_name_of_the_device() {
    let parent = UsbDevice {
        hid: false,
        ..usb_device(0x1B1C, 0x0C32, Some("Example Hub Controller"), true)
    };
    let function = UsbDevice {
        name: Some("USB Input Device".to_owned()),
        bus_reported: false,
        ..usb_device(0x1B1C, 0x0C32, None, false)
    };
    for devices in [
        vec![parent.clone(), function.clone()],
        vec![function.clone(), parent.clone()],
    ] {
        let mut f = Facts::default();
        usb_items(&mut f, &Ok(devices.into_iter().map(Ok).collect()));
        assert_eq!(
            lines(f),
            [
                "usb.0.id = 1B1C:0C32",
                "usb.0.name = Example Hub Controller",
                "usb.count = 1"
            ]
        );
    }
    // Neither node HID: not listed.
    let mut f = Facts::default();
    usb_items(&mut f, &Ok(vec![Ok(parent)]));
    assert_eq!(lines(f), ["usb.count = 0"]);
}

/// R430-F08: the number of devices a cap dropped is written, and only when it is not zero; the devices that are not
/// HID do not count as dropped.
#[test]
fn the_number_of_dropped_devices_is_written_only_when_there_is_one() {
    let mut devices: Vec<Result<UsbDevice, String>> = (0..16u16)
        .map(|p| Ok(usb_device(0x0B05, 0x1000 + p, None, false)))
        .collect();
    for p in 0..5u16 {
        devices.push(Ok(UsbDevice {
            hid: false,
            ..usb_device(0x0B05, 0x2000 + p, None, false)
        }));
    }
    let mut f = Facts::default();
    usb_items(&mut f, &Ok(devices.clone()));
    let s = snapshot(f);
    assert_eq!(s.get("usb.count"), Some("16"));
    assert_eq!(s.get("usb.more"), None, "16 found, 16 listed");
    devices.push(Ok(usb_device(0x1B1C, 0x0001, None, false)));
    let mut f = Facts::default();
    usb_items(&mut f, &Ok(devices));
    assert_eq!(snapshot(f).get("usb.more"), Some("1"));
}
