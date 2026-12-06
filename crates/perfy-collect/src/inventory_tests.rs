#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use crate::edid::{RangeLimits, Timing};
use perfy_model::time::ManualClock;
use perfy_testkit::TestDir;
use perfy_win::pci::{PlatformDevice, PlatformRole};
use std::sync::Mutex;

// The bounded-read tests of this file share the process-wide places of the file reads (`WSLCONFIG_READS` and the
// others): each assumes a process of its own, as nextest runs every test (the gate V1 and the hw profile). Under
// libtest's threads in one process they would race, a stuck read of one holding the place another expects free
// (W2CR-F04).

/// This machine's profile (`tests/machines/`), for the hw tests of the inventory and its battery facts (one copy per
/// crate: the module is loaded once).
#[path = "../../../tests/machines/profile.rs"]
pub(super) mod machine_profile;

/// The EDID facts of this machine's monitor as parsed (scrubbed: generic manufacturer and product).
fn edid_4k60() -> Edid {
    Edid {
        manufacturer: "ABC".to_owned(),
        product: 0x1234,
        version: 1,
        revision: 3,
        name: Some("Example 4K".to_owned()),
        preferred: Some(Timing {
            width: 3840,
            height: 2160,
            refresh_mhz: 60_000,
        }),
        timings: vec![
            Timing {
                width: 3840,
                height: 2160,
                refresh_mhz: 60_000,
            },
            Timing {
                width: 3840,
                height: 2160,
                refresh_mhz: 29_970,
            },
        ],
        range: Some(RangeLimits {
            v_min_hz: 56,
            v_max_hz: 61,
            range_only: false,
        }),
    }
}

/// A scrubbed snapshot shaped like this machine's (one 4K60 monitor without VRR range, an RX 9070 with a
/// 256 MiB BAR, automatic pagefile, no `.wslconfig`, one PATH folder writable by Authenticated Users).
fn machine_like() -> Snapshot {
    let mut f = Facts::default();
    f.put("display.count", "1");
    display_items(&mut f, 0, Some(Some(&edid_4k60())));
    f.put("gpu.count", "1");
    gpu_items(
        &mut f,
        0,
        Some((0x1002, 0x7550)),
        Some(16 * GIB),
        Some(256 * MIB),
    );
    gpu_class_items(&mut f, 0, Some("discrete"), Some(16 * GIB), Some(true));
    net_items(
        &mut f,
        &[
            NetInterface {
                speed_max: Some(2_500),
                description: "Example PCIe 2.5GbE Controller".to_owned(),
                ..net_interface("net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "Ethernet")
            },
            NetInterface {
                kind: crate::providers::net::Kind::WiFi,
                description: "Example Wi-Fi 7 Network Adapter".to_owned(),
                ..net_interface("net/{1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "Wi-Fi")
            },
        ],
    );
    net_virtual_item(&mut f, 12);
    devices::platform_items(
        &mut f,
        &Ok([
            (
                PlatformRole::Host,
                (0x1022, 0x14D8),
                0x00,
                "PCI standard host CPU bridge",
                0,
            ),
            (
                PlatformRole::Isa,
                (0x1022, 0x790E),
                0x51,
                "PCI standard ISA bridge",
                0x0014_0003,
            ),
            (
                PlatformRole::Smbus,
                (0x1022, 0x790B),
                0x61,
                "SM Bus Controller",
                0x0014_0000,
            ),
        ]
        .map(|(role, (vendor, device), revision, name, address)| {
            Ok(PlatformDevice {
                role,
                vendor,
                device,
                revision: Some(revision),
                name: Some(name.to_owned()),
                bus: Some(0),
                address: Some(address),
            })
        })
        .to_vec()),
    );
    devices::usb_items(
        &mut f,
        &Ok(vec![Ok(perfy_win::usb::UsbDevice {
            vendor: 0x1E71,
            product: 0x2007,
            name: Some("Example AIO Cooler".to_owned()),
            bus_reported: true,
            hid: true,
        })]),
    );
    disk_items(
        &mut f,
        &[
            ("WD_BLACK SN850X 4000GB".to_owned(), "nvme", "nvme"),
            ("WDC WD80EAAZ-00BXBB0".to_owned(), "hdd", "sata"),
        ],
    );
    disk_volume_items(
        &mut f,
        &[vec![1], vec![0]],
        &[(b'C', vec![1]), (b'D', vec![0])],
        Some(b'C'),
    );
    f.put(
        "pagefile.mode",
        pagefile_mode(&[r"?:\pagefile.sys".to_owned()]),
    );
    f.put("pagefile.config", r"?:\pagefile.sys");
    f.put("wsl.config", "absent");
    path_items(
        &mut f,
        &[
            (r"C:\WINDOWS\system32".to_owned(), PathAcl::AdminOnly),
            (
                r"C:\ExampleSDK\1.0\Bin".to_owned(),
                acl_of(Err(secdesc::AclProblem::WritableBy {
                    sid: "S-1-5-11".to_owned(),
                    mask: 0x0013_01BF,
                })),
            ),
            (
                r"C:\Users\someone\bin".to_owned(),
                PathAcl::Missing(ParentCheck {
                    parent: Some(r"C:\Users\someone".to_owned()),
                    acl: ParentAcl::Creatable("owner a local or domain account".to_owned()),
                }),
            ),
        ],
    );
    f.into_snapshot(Timestamp::from_secs(1_791_115_200))
}

fn text(s: &Snapshot) -> String {
    s.items()
        .iter()
        .map(|i| format!("{} = {}\n", i.key, i.value))
        .collect()
}

/// Golden of the snapshot items (scrubbed by construction): keys, value formats and order.
#[test]
fn a_machine_like_snapshot_matches_its_golden() {
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/inventory-snapshot.txt");
    perfy_testkit::golden::assert_text(&golden, &text(&machine_like()));
}

#[test]
fn display_items_say_when_there_is_no_edid_or_no_vrr_range() {
    let mut f = Facts::default();
    display_items(&mut f, 0, None);
    display_items(&mut f, 1, Some(None));
    let mut e = edid_4k60();
    e.range = Some(RangeLimits {
        v_min_hz: 48,
        v_max_hz: 144,
        range_only: true,
    });
    display_items(&mut f, 2, Some(Some(&e)));
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("display.0.edid"), Some("absent"));
    assert_eq!(s.get("display.1.edid"), Some("invalid"));
    assert_eq!(s.get("display.2.vrr"), Some("48-144 Hz"));
    assert_eq!(s.get("display.2.refresh_rates"), Some("60.00, 29.97 Hz"));
}

/// BC-2840 regression test: an EDID that could not be read gives an error for that monitor, not `absent` (a
/// monitor without an EDID); a monitor without one is still `absent`.
#[test]
fn a_monitor_whose_edid_read_failed_is_not_without_an_edid() {
    let mut f = Facts::default();
    let failed = Err(perfy_win::Error::cr("CM_Open_DevNode_Key", 0x33));
    monitor_items(&mut f, 0, &failed);
    monitor_items(&mut f, 1, &Ok(None));
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(
        (s.get("display.0.edid"), s.get("display.1.edid")),
        (None, Some("absent"))
    );
    assert!(
        s.get("display.0.error")
            .is_some_and(|e| e.contains("CM_Open_DevNode_Key"))
    );
}

#[test]
fn resizable_bar_is_on_only_when_one_bar_maps_the_whole_vram() {
    let state = |vram, bar| {
        let mut f = Facts::default();
        gpu_items(&mut f, 0, None, vram, bar);
        f.into_snapshot(Timestamp::from_secs(0))
            .get("gpu.0.resizable_bar")
            .unwrap()
            .to_owned()
    };
    assert_eq!(state(Some(16 * GIB), Some(16 * GIB)), "on");
    assert_eq!(state(Some(16 * GIB), Some(32 * GIB)), "on");
    assert_eq!(state(Some(16 * GIB), Some(256 * MIB)), "off");
    assert_eq!(state(None, Some(256 * MIB)), "unknown");
    assert_eq!(state(Some(0), Some(256 * MIB)), "unknown");
    assert_eq!(bytes_text(256 * MIB), "256 MiB");
    assert_eq!(bytes_text(16 * GIB), "16 GiB");
    assert_eq!(bytes_text(1000), "1000 B");
    assert_eq!(bytes_text(16_974_905_344), "16188.5 MiB");
}

/// The `gpu.N` facts follow the entity order, whatever order the enumeration lists the GPUs in; an adapter that
/// leaves the list moves the ones after it down one index (NPU-EXCLUDE drops an NPU that passed the old filter).
#[test]
fn gpu_facts_are_indexed_in_entity_order() {
    let read = |id: &str, ven_dev: (u16, u16), kind: &'static str| GpuRead {
        entity: perfy_model::identity::EntityKey::gpu(id).unwrap(),
        ven_dev: Some(ven_dev),
        vram: Some(16 * GIB),
        largest_bar: Some(256 * MIB),
        kind: Some(kind),
        hags: Some(true),
        name: Some("GPU".to_owned()),
    };
    let igpu = read(r"PCI\VEN_8086&DEV_64A0\3", (0x8086, 0x64A0), "integrated");
    let npu = read(r"PCI\VEN_8086&DEV_643E\3", (0x8086, 0x643E), "discrete");
    let dgpu = read(r"PCI\VEN_10DE&DEV_28E0\4", (0x10DE, 0x28E0), "discrete");
    let facts_of = |gpus: &[GpuRead]| {
        let mut f = Facts::default();
        gpu_facts(&mut f, gpus);
        f.into_snapshot(Timestamp::from_secs(0))
    };
    let all = facts_of(&[igpu.clone(), npu, dgpu.clone()]);
    let devices = |s: &Snapshot| -> Vec<String> {
        (0..4)
            .filter_map(|i| s.get(&format!("gpu.{i}.device")).map(str::to_owned))
            .collect()
    };
    assert_eq!(all.get("gpu.count"), Some("3"));
    assert_eq!(devices(&all), ["10DE:28E0", "8086:643E", "8086:64A0"]);
    assert_eq!(all.get("gpu.2.kind"), Some("integrated"));
    let without_npu = facts_of(&[igpu, dgpu]);
    assert_eq!(without_npu.get("gpu.count"), Some("2"));
    assert_eq!(devices(&without_npu), ["10DE:28E0", "8086:64A0"]);
    assert_eq!(without_npu.get("gpu.1.kind"), Some("integrated"));
}

/// UIR-23: the GPU name and the network alias are escaped and bounded; blank names give no item; each interface
/// gets its entity key, the join key of its series.
#[test]
fn gpu_names_and_network_aliases_are_escaped_items() {
    let mut facts = Facts::default();
    gpu_name_item(&mut facts, 0, Some("  AMD Radeon RX 9070 "));
    gpu_name_item(&mut facts, 1, Some("   "));
    gpu_name_item(&mut facts, 2, None);
    net_items(
        &mut facts,
        &[
            net_interface(
                "net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}",
                "Ethernet \u{202e}2",
            ),
            net_interface(
                "net/{1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}",
                &"x".repeat(400),
            ),
        ],
    );
    let items: Vec<(&str, &str)> = facts
        .items()
        .iter()
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    assert_eq!(items[0], ("gpu.0.name", "AMD Radeon RX 9070"));
    assert!(
        !items
            .iter()
            .any(|(k, _)| k.starts_with("gpu.1") || k.starts_with("gpu.2"))
    );
    assert!(items.contains(&("net.count", "2")));
    assert!(items.contains(&("net.0.entity", "net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}")));
    let alias = items
        .iter()
        .find(|(k, _)| *k == "net.0.alias")
        .expect("alias")
        .1;
    assert!(
        !alias.contains('\u{202e}'),
        "bidirectional controls are escaped: {alias}"
    );
    assert!(alias.starts_with("Ethernet "), "{alias}");
    let long = items
        .iter()
        .find(|(k, _)| *k == "net.1.alias")
        .expect("alias")
        .1;
    assert!(long.len() <= 256, "{}", long.len());
}

// --- network kind and highest speed (item 419, D19) -------------------------------------------------------

/// A wired interface without a speed list.
fn net_interface(entity: &str, alias: &str) -> NetInterface {
    NetInterface {
        entity: entity.to_owned(),
        alias: alias.to_owned(),
        kind: crate::providers::net::Kind::Wired,
        physical: true,
        description: String::new(),
        speed_max: None,
        error: None,
    }
}

/// The scripted interface GUID and its device instance id (both placeholders).
const NET_GUID: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const NET_DEVICE: &str = r"PCI\VEN_FFFF&DEV_0001&SUBSYS_00000000&REV_01\4&PLACEHOLDER&0&00E4";
/// The keys of the scripted registry, as `speed_max_mbps` names them.
const NET_CONNECTION: &str = r"SYSTEM\CurrentControlSet\Control\Network\{4d36e972-e325-11ce-bfc1-08002be10318}\{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}\Connection";
const NET_LIST: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}\0002\Ndi\Params\*SpeedDuplex\enum";

/// A registry of one adapter whose driver lists `names` (`*SpeedDuplex` value names), with every other value absent.
/// `device` is its `PnPInstanceId`, `driver` its `Driver` value; `None` leaves them out.
struct Registry {
    device: Option<String>,
    driver: Option<String>,
    names: Vec<String>,
    /// The key and value whose read fails with access denied.
    denied: Option<(&'static str, &'static str)>,
}

impl Registry {
    fn listing(names: &[&str]) -> Registry {
        Registry {
            device: Some(NET_DEVICE.to_owned()),
            driver: Some(r"{4D36E972-E325-11CE-BFC1-08002BE10318}\0002".to_owned()),
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            denied: None,
        }
    }

    fn read(&self, key: &str, value: &str) -> Result<Option<Vec<String>>, perfy_win::Error> {
        if let Some((k, v)) = self.denied
            && key.eq_ignore_ascii_case(k)
            && (v == "*" || value == v)
        {
            return Err(perfy_win::Error::win32("RegGetValueW", 5));
        }
        let device_key = format!(
            r"SYSTEM\CurrentControlSet\Enum\{}",
            self.device.as_deref().unwrap_or_default()
        );
        let found = if key.eq_ignore_ascii_case(NET_CONNECTION) && value == "PnPInstanceId" {
            self.device.clone()
        } else if self.device.is_some() && key == device_key && value == "Driver" {
            self.driver.clone()
        } else if key.eq_ignore_ascii_case(NET_LIST) && self.names.iter().any(|n| n == value) {
            Some(format!("speed {value}"))
        } else {
            None
        };
        Ok(found.map(|v| vec![v]))
    }

    fn speed(&self) -> Result<Option<u64>, String> {
        speed_max_mbps(&|k, v| self.read(k, v), NET_GUID)
    }
}

/// Item 419: the highest speed the driver lists in its standardized `*SpeedDuplex` keyword: the enumerated values 1
/// to 10 (10 Mbit/s to 100 Gbit/s) and the values given directly in Mbit/s (2 500 for 2.5 Gbit/s, as this PC's
/// adapter lists it); Auto Negotiation alone or no keyword is no speed.
#[test]
fn the_highest_speed_is_the_highest_value_the_driver_lists() {
    let speed = |names: &[&str]| Registry::listing(names).speed();
    assert_eq!(
        speed(&["0", "1", "2", "3", "4", "6", "2500"]),
        Ok(Some(2_500))
    );
    assert_eq!(
        speed(&["0", "1", "2", "3", "4"]),
        Ok(Some(100)),
        "a 10/100 adapter"
    );
    assert_eq!(speed(&["0", "3", "4", "5", "6"]), Ok(Some(1_000)));
    assert_eq!(speed(&["0", "6", "7"]), Ok(Some(10_000)));
    assert_eq!(speed(&["10", "800000"]), Ok(Some(800_000)));
    assert_eq!(speed(&["0", "6", "5000"]), Ok(Some(5_000)));
    assert_eq!(speed(&["0"]), Ok(None), "Auto Negotiation alone");
    assert_eq!(speed(&[]), Ok(None), "no *SpeedDuplex keyword");
    // A number that is no value of the keyword is not read: never a speed the driver did not list.
    assert_eq!(speed(&["0", "4", "11", "999", "3000"]), Ok(Some(100)));
}

/// AGENTS.md §15 (absent): an interface without a connection key or a device without a `Driver` value has no speed
/// and no error.
#[test]
fn an_adapter_without_its_keys_has_no_speed_and_no_error() {
    let mut r = Registry::listing(&["6"]);
    r.device = None;
    assert_eq!(r.speed(), Ok(None));
    let mut r = Registry::listing(&["6"]);
    r.driver = None;
    assert_eq!(r.speed(), Ok(None));
}

/// AGENTS.md §15 (unreadable): a read that fails at any stage is an error that names the stage and the API, never the
/// device id or a path, and no speed.
#[test]
fn an_unreadable_key_is_an_error_without_the_device_id() {
    for (key, value) in [
        (NET_CONNECTION, "PnPInstanceId"),
        (NET_LIST, "2500"),
        (NET_LIST, "*"),
    ] {
        let mut r = Registry::listing(&["0", "6", "2500"]);
        r.denied = Some((key, value));
        let e = r.speed().expect_err("access denied");
        assert!(e.starts_with(SPEED_NOT_READ), "{e}");
        assert!(e.contains("RegGetValueW"), "{e}");
        assert!(!e.contains("PLACEHOLDER") && !e.contains("PCI"), "{e}");
    }
}

/// AGENTS.md §15 (garbage): a device id or a `Driver` value that cannot name its key (another root, an empty
/// segment, control characters, too long; another device class, no number) is refused before any read of it.
#[test]
fn a_malformed_device_id_or_driver_key_is_refused() {
    for device in [
        r"\Registry\Machine\SAM",
        r"PCI\\VEN_FFFF",
        "PCI\\VEN\u{7}FFFF",
        "PCI\\VEN FFFF",
        "",
        &"A".repeat(201),
        "PCI\\VEN_FFFF\\",
    ] {
        let mut r = Registry::listing(&["6"]);
        r.device = Some(device.to_owned());
        let got = r.speed();
        assert!(
            matches!(&got, Err(e) if e.starts_with(SPEED_NOT_READ)) || got == Ok(None),
            "{device:?}: {got:?}"
        );
        assert_ne!(got, Ok(Some(1_000)), "{device:?}");
    }
    for driver in [
        r"{4d36e968-e325-11ce-bfc1-08002be10318}\0000",
        r"{4d36e972-e325-11ce-bfc1-08002be10318}\00a2",
        r"{4d36e972-e325-11ce-bfc1-08002be10318}\02",
        r"{4d36e972-e325-11ce-bfc1-08002be10318}\0002\Ndi",
        r"{4d36e972-e325-11ce-bfc1-08002be10318}",
        "..\\..\\SAM",
    ] {
        let mut r = Registry::listing(&["6"]);
        r.driver = Some(driver.to_owned());
        let e = r.speed().expect_err(driver);
        assert!(e.starts_with(SPEED_NOT_READ), "{driver}: {e}");
    }
}

/// HRS-4: a physical adapter's description is written, cleaned and bounded; a virtual adapter's never is, whatever
/// text its row holds (a VPN's name, for example); `net.N.physical` says which is which.
#[test]
fn only_a_physical_adapters_description_is_written() {
    let mut facts = Facts::default();
    let physical = NetInterface {
        description: "Realtek PCIe 2.5GbE Family Controller".to_owned(),
        ..net_interface("net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "Ethernet")
    };
    let vpn = NetInterface {
        physical: false,
        description: "ExampleVPN Tunnel Adapter".to_owned(),
        ..net_interface("net/{1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "")
    };
    let garbage = NetInterface {
        description: format!("Evil\u{7}\u{1b}[31m  Adapter\n{}", "x".repeat(600)),
        ..net_interface("net/{2f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "")
    };
    let blank = NetInterface {
        description: " \t\u{7} ".to_owned(),
        ..net_interface("net/{3f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "")
    };
    net_items(&mut facts, &[physical, vpn, garbage, blank]);
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(
        s.get("net.0.description"),
        Some("Realtek PCIe 2.5GbE Family Controller")
    );
    assert_eq!(s.get("net.0.physical"), Some("yes"));
    assert_eq!(s.get("net.1.physical"), Some("no"));
    assert_eq!(
        s.get("net.1.description"),
        None,
        "a virtual adapter is not named"
    );
    assert!(
        !s.items().iter().any(|i| i.value.contains("ExampleVPN")),
        "the virtual adapter's text is nowhere in the facts"
    );
    let cut = s.get("net.2.description").unwrap();
    assert!(cut.starts_with("Evil[31m Adapter x"), "{cut}");
    assert!(
        cut.len() <= 96 && !cut.chars().any(char::is_control),
        "{cut}"
    );
    assert_eq!(
        s.get("net.3.description"),
        None,
        "nothing left of a blank text"
    );
}

/// HRS-4: the virtual interfaces are counted once per interface GUID, without the loopback interface, filter bindings, the
/// hardware interfaces and the ones whose device is gone.
#[test]
fn virtual_interfaces_are_counted_not_named() {
    let row = |guid: u128, hardware: bool, filter: bool, oper_status: i32, if_type: u32| {
        perfy_win::net::Described {
            interface: perfy_win::net::Interface {
                luid: guid as u64,
                index: 1,
                guid,
                if_type,
                hardware,
                oper_status,
                media_connect_state: 0,
                physical_medium: 0,
                transmit_link_speed: 0,
                receive_link_speed: 0,
                in_octets: 0,
                out_octets: 0,
                in_errors: 0,
                out_errors: 0,
                in_discards: 0,
                out_discards: 0,
            },
            alias: String::new(),
            description: "ExampleVPN Tunnel Adapter".to_owned(),
            filter,
        }
    };
    let rows = [
        row(1, true, false, 1, 6),
        row(2, false, false, 1, 6),
        row(2, false, false, 2, 6),
        row(3, false, false, 2, 131),
        row(4, false, false, 6, 6),
        row(5, false, false, 1, 24),
        row(6, false, true, 1, 6),
    ];
    assert_eq!(virtual_interfaces(&rows, &|_| None), 2);
    assert_eq!(virtual_interfaces(&[], &|_| None), 0);
    // R430-F05: the software devices Windows creates (`SWD`, the WAN miniports) are not counted; a `ROOT` device is.
    let by_bus = |guid: &str| Some(if guid.ends_with('2') { "SWD" } else { "ROOT" }.to_owned());
    assert_eq!(virtual_interfaces(&rows, &by_bus), 1);
    let mut facts = Facts::default();
    net_virtual_item(&mut facts, 2);
    assert_eq!(
        facts
            .into_snapshot(Timestamp::from_secs(0))
            .get("net.virtual_count"),
        Some("2")
    );
}

/// HRS-4, valid on any Windows 11 PC: the real interface table gives each adapter the flag, the description of a
/// physical one only, and the count of the virtual ones.
#[test]
fn os_the_real_interfaces_give_the_flag_the_description_and_the_virtual_count() {
    let mut facts = Facts::default();
    nets(&mut facts);
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert!(s.get("net.error").is_none(), "{:?}", s.get("net.error"));
    let count: usize = s.get("net.count").unwrap().parse().unwrap();
    assert!(s.get("net.virtual_count").unwrap().parse::<usize>().is_ok());
    for i in 0..count {
        let physical = s.get(&format!("net.{i}.physical")).unwrap();
        assert!(["yes", "no"].contains(&physical));
        let description = s.get(&format!("net.{i}.description"));
        assert!(description.is_none_or(|d| d.len() <= 96), "net.{i}");
        assert!(physical == "yes" || description.is_none(), "net.{i}");
    }
}

/// Item 419: the kind, the highest speed and the error of each interface are items of its index; an interface whose
/// list is not read has no `speed_max`.
#[test]
fn the_kind_and_the_highest_speed_are_items_of_each_interface() {
    let mut facts = Facts::default();
    let wired = NetInterface {
        speed_max: Some(2_500),
        ..net_interface("net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "Ethernet")
    };
    let wifi = NetInterface {
        kind: crate::providers::net::Kind::WiFi,
        ..net_interface("net/{1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "Wi-Fi")
    };
    let unread = NetInterface {
        kind: crate::providers::net::Kind::Other,
        error: Some(format!(
            "{SPEED_NOT_READ}: the adapter's connection key: RegGetValueW failed"
        )),
        ..net_interface("net/{2f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}", "")
    };
    net_items(&mut facts, &[wired, wifi, unread]);
    let items: Vec<(&str, &str)> = facts
        .items()
        .iter()
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    for want in [
        ("net.count", "3"),
        ("net.0.kind", "wired"),
        ("net.0.speed_max", "2500 Mbit/s"),
        ("net.1.kind", "wifi"),
        ("net.2.kind", "other"),
    ] {
        assert!(items.contains(&want), "{want:?} in {items:?}");
    }
    assert!(
        !items
            .iter()
            .any(|(k, _)| *k == "net.1.speed_max" || *k == "net.2.speed_max")
    );
    assert!(
        items
            .iter()
            .any(|(k, v)| *k == "net.2.error" && v.starts_with(SPEED_NOT_READ))
    );
    let snapshot = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(snapshot.get("net.0.speed_max"), Some("2500 Mbit/s"));
}

/// AGENTS.md §15: any registry answers (values present or not, any failure, any device id or driver key) give a
/// speed of the keyword's values, no speed, or an error; never a panic and never the device id in an error.
#[test]
fn any_registry_answers_give_a_listed_speed_or_none() {
    let listed: Vec<u64> = SPEED_DUPLEX
        .iter()
        .map(|(_, m)| *m)
        .chain(SPEED_DIRECT)
        .collect();
    let names: Vec<String> = SPEED_DUPLEX
        .iter()
        .map(|(n, _)| (*n).to_owned())
        .chain(SPEED_DIRECT.iter().map(u64::to_string))
        .chain(["0", "11", "-1", "abc"].map(str::to_owned))
        .collect();
    perfy_testkit::check("net-speed-list", 3_000, |rng, _| {
        let pick = |rng: &mut perfy_testkit::Rng, from: &[&str]| {
            from[rng.below(from.len() as u64) as usize].to_owned()
        };
        let mut r = Registry::listing(&[]);
        r.names = names.iter().filter(|_| rng.chance(0.3)).cloned().collect();
        if rng.chance(0.2) {
            r.device = rng
                .chance(0.5)
                .then(|| pick(rng, &[r"\x", "a\\\\b", "\u{0}", NET_DEVICE, ""]));
        }
        if rng.chance(0.2) {
            r.driver = rng.chance(0.5).then(|| {
                pick(
                    rng,
                    &[
                        r"{4d36e972-e325-11ce-bfc1-08002be10318}\9999",
                        "x\\0001",
                        "",
                        "\\",
                    ],
                )
            });
        }
        if rng.chance(0.1) {
            r.denied = Some((NET_LIST, "*"));
        }
        match r.speed() {
            Ok(Some(m)) if !listed.contains(&m) => Err(format!("{m} is no listed speed")),
            Err(e) if e.contains("PLACEHOLDER") => Err(format!("the device id in {e}")),
            _ => Ok(()),
        }
    });
}

#[test]
fn disk_classes_follow_the_bus_and_the_seek_penalty() {
    use crate::providers::disk::class_name;
    assert_eq!(class_name(17, Some(true)), "nvme");
    assert_eq!(class_name(11, Some(false)), "ssd");
    assert_eq!(class_name(11, Some(true)), "hdd");
    assert_eq!(class_name(7, None), "unknown");
}

/// Volume letters per disk: letter order, a spanned volume on every disk it spans, a disk without a letter has no
/// `volumes` key, and only the system volume's disk gets `system`.
#[test]
fn each_disk_lists_its_volume_letters_and_the_system_disk_is_marked() {
    let mut f = Facts::default();
    disk_volume_items(
        &mut f,
        &[vec![1], vec![0], vec![2], vec![3, 4]],
        &[
            (b'E', vec![0]),
            (b'C', vec![1]),
            (b'D', vec![0, 2]),
            (b'F', vec![1]),
            (b'G', vec![4]),
        ],
        Some(b'C'),
    );
    let items: Vec<(&str, &str)> = f
        .items()
        .iter()
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    assert_eq!(
        items,
        [
            ("disk.0.volumes", "C: F:"),
            ("disk.0.system", "yes"),
            ("disk.1.volumes", "D: E:"),
            ("disk.2.volumes", "D:"),
            ("disk.3.volumes", "G:"),
        ]
    );
}

#[test]
fn disks_without_volumes_or_a_known_system_letter_get_no_volume_keys() {
    let mut f = Facts::default();
    disk_volume_items(&mut f, &[vec![0], vec![1]], &[(b'D', vec![1])], None);
    let keys: Vec<&str> = f.items().iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, ["disk.1.volumes"]);
}

/// Any Windows 11 PC: the disk that holds the system drive lists its letter and is the only system disk.
#[test]
fn os_the_system_drive_is_listed_on_the_one_system_disk() {
    let s = snapshot(Timestamp::from_secs(0));
    let system = std::env::var("SystemDrive")
        .expect("SystemDrive")
        .to_ascii_uppercase();
    let count: usize = s
        .get("disk.count")
        .and_then(|c| c.parse().ok())
        .expect("disk.count");
    let marked: Vec<usize> = (0..count)
        .filter(|i| s.get(&format!("disk.{i}.system")) == Some("yes"))
        .collect();
    assert_eq!(marked.len(), 1, "{}", text(&s));
    let volumes = s
        .get(&format!("disk.{}.volumes", marked[0]))
        .expect("the system disk's volumes");
    assert!(volumes.split(' ').any(|v| v == system), "{volumes}");
}

#[test]
fn pagefile_modes_follow_the_paging_files_entries() {
    let m = |e: &[&str]| pagefile_mode(&e.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(m(&[r"?:\pagefile.sys"]), "automatic");
    assert_eq!(m(&[r"C:\pagefile.sys 0 0"]), "system managed");
    assert_eq!(m(&[r"C:\pagefile.sys"]), "system managed");
    assert_eq!(m(&[r"C:\pagefile.sys 16384 32768"]), "custom");
    assert_eq!(
        m(&[r"C:\pagefile.sys 0 0", r"D:\pagefile.sys 1024 2048"]),
        "custom"
    );
    assert_eq!(m(&[]), "none");
    assert_eq!(m(&[""]), "none");
}

/// The `.wslconfig` fact is its SHA-256, never its content; a missing file or profile says so.
#[test]
fn wslconfig_is_hashed_never_copied() {
    let dir = TestDir::new("inventory-wsl");
    let profile = dir.path().to_str().unwrap();
    assert_eq!(wslconfig_value(Some(profile)), "absent");
    std::fs::write(dir.join(".wslconfig"), "[wsl2]\nmemory=16GB\n").unwrap();
    let v = wslconfig_value(Some(profile));
    assert!(v.starts_with("sha256:") && v.len() == 7 + 64, "{v}");
    assert!(!v.contains("memory"));
    assert_eq!(wslconfig_value(None), "no user profile");
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    assert_eq!(
        wslconfig_value(Some(&format!(r"{windows}\ServiceProfiles\LocalService"))),
        "no user profile"
    );
}

/// A junction made with `mklink /J` (no privilege needed).
fn junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("mklink");
    assert!(status.success(), "mklink /J failed");
}

/// R14-F01: the user owns `.wslconfig` and its folder; a file reached through a junction or with a second link is
/// not read (it could name a file the user cannot read), and a plain one is.
#[test]
fn os_a_wslconfig_behind_a_junction_or_with_a_second_link_is_not_read() {
    let dir = TestDir::new("inventory-wsl-reparse");
    let real = dir.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join(".wslconfig"), "[wsl2]\n").unwrap();
    let plain = wslconfig_value(Some(real.to_str().unwrap()));
    assert!(plain.starts_with("sha256:"), "{plain}");
    let link = dir.join("profile");
    junction(&link, &real);
    assert_eq!(wslconfig_value(Some(link.to_str().unwrap())), "unreadable");
    let linked = dir.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::hard_link(real.join(".wslconfig"), linked.join(".wslconfig")).unwrap();
    assert_eq!(
        wslconfig_value(Some(linked.to_str().unwrap())),
        "unreadable"
    );
}

/// R14-F01: a file read that does not end (an oplock whose holder never acknowledges the break) is given up after
/// the wait, at most [`MAX_WAITING_READS`] are left waiting, and reads run again once they end.
#[test]
fn a_blocked_file_read_is_given_up_and_waiting_reads_are_bounded() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let blocked = Arc::new(Mutex::new(blocked));
    let started = std::time::Instant::now();
    for _ in 0..MAX_WAITING_READS {
        let blocked = Arc::clone(&blocked);
        let read = read_with_wait(&WSLCONFIG_READS, Duration::from_millis(50), move || {
            let _ = blocked.lock().map(|rx| rx.recv());
            FileRead::Absent
        });
        assert_eq!(read, FileRead::NotRead(NotRead::TimedOut));
    }
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    let read = read_with_wait(&WSLCONFIG_READS, FILE_WAIT, move || {
        flag.store(true, Ordering::SeqCst);
        FileRead::Absent
    });
    assert_eq!(
        read,
        FileRead::NotRead(NotRead::Busy),
        "skipped while the source's place is held"
    );
    assert!(!ran.load(Ordering::SeqCst), "the skipped read did not run");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while WSLCONFIG_READS.waiting() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        read_with_wait(&WSLCONFIG_READS, FILE_WAIT, || FileRead::Absent),
        FileRead::Absent
    );
}

/// BC-2700 regression test: a read that panics gives its place back among the waiting reads (the count is a guard
/// moved into the worker), so after more panicking reads than [`MAX_WAITING_READS`] a read still runs, with its
/// typed result.
#[test]
fn a_read_that_panics_frees_its_place_among_the_waiting_reads() {
    for _ in 0..=MAX_WAITING_READS {
        let read = wait_for(&WSLCONFIG_READS, FILE_WAIT, || -> u32 {
            panic!("an injected read panic")
        });
        assert!(matches!(read, Err(Waited::Thread(_))), "{read:?}");
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while WSLCONFIG_READS.waiting() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(wait_for(&WSLCONFIG_READS, FILE_WAIT, || 7_u32), Ok(7));
    assert_eq!(
        read_with_wait(&WSLCONFIG_READS, FILE_WAIT, || FileRead::Absent),
        FileRead::Absent
    );
}

/// W2CR-F01 regression test (BC-2701): `.wslconfig` reads that never return (a user's oplock whose break is never
/// acknowledged, R14-F01), in two snapshots, hold the place of the `.wslconfig` reads only: the next `.wslconfig`
/// read is skipped (`not checked`), while the driver image read (the X3D driver's version) and the OEM tool read still
/// run, and `.wslconfig` is read again once the stuck read ends. With one set of places for every file read, the two
/// stuck reads took both and the other two sources timed out.
#[test]
fn a_stuck_wslconfig_read_leaves_the_driver_image_and_oem_tool_reads_working() {
    let dir = TestDir::new("inventory-stuck-wsl");
    let profile = dir.path().to_str().unwrap().to_owned();
    std::fs::write(dir.join(".wslconfig"), "[wsl2]\n").unwrap();
    // A copy of an image with a version resource, with one link (inbox images have a second one, which the OEM
    // tool read refuses).
    let windows = perfy_win::oscheck::system_root().unwrap();
    let image = dir.join("tool.exe");
    std::fs::copy(format!(r"{windows}\System32\cmd.exe"), &image).unwrap();
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let blocked = Arc::new(Mutex::new(blocked));
    let stuck: Vec<FileRead> = (0..2)
        .map(|_| {
            let blocked = Arc::clone(&blocked);
            read_with_wait(&WSLCONFIG_READS, Duration::from_millis(50), move || {
                let _ = blocked.lock().map(|rx| rx.recv());
                FileRead::Absent
            })
        })
        .collect();
    let wsl_while_stuck = wslconfig_value(Some(&profile));
    let driver = platform::read_driver_image(image.to_str().unwrap().to_owned());
    let tool = oemtool::probe_file(&image);
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while WSLCONFIG_READS.waiting() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let wsl_after = wslconfig_value(Some(&profile));
    assert_eq!(
        stuck,
        vec![
            FileRead::NotRead(NotRead::TimedOut),
            FileRead::NotRead(NotRead::Busy)
        ]
    );
    // BC-2840: a skipped read does not say that a file is there.
    assert_eq!(wsl_while_stuck, "not checked");
    assert!(
        matches!(&driver, FileRead::Bytes(b) if b.starts_with(b"MZ")),
        "the driver image read runs: {:?}",
        std::mem::discriminant(&driver)
    );
    assert!(
        matches!(tool, oemtool::Found::Present(Some(_))),
        "the OEM tool read runs: {tool:?}"
    );
    assert!(wsl_after.starts_with("sha256:"), "{wsl_after}");
}

/// BC-2841 regression test: a read's place is free once its result has arrived, also while its worker thread has
/// not ended yet (preempted after the send, as under build load), so the next read of the same source runs. The
/// place was released after the send, and the next read was skipped as busy: `oemtool.lenovo.su` was `present`
/// under empty folders (BC-2840).
#[test]
fn a_read_gives_its_place_back_before_its_result_arrives() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let first = wait_for_then(
        &WSLCONFIG_READS,
        FILE_WAIT,
        || 1_u32,
        move || {
            let _ = blocked.recv();
        },
    );
    let second = wait_for(&WSLCONFIG_READS, FILE_WAIT, || 2_u32);
    drop(release);
    assert_eq!((first, second), (Ok(1), Ok(2)));
}

/// BC-2840 regression test: an open that fails without showing a file there (here `ERROR_INVALID_NAME`) is a read
/// that did not happen, not an absent file; a missing file is still absent. Both were `Absent`.
#[test]
fn os_a_driver_image_whose_open_fails_is_not_read_rather_than_absent() {
    let dir = TestDir::new("inventory-driver-open");
    let missing = dir.join("missing.sys");
    assert_eq!(
        platform::read_driver_image(missing.to_str().unwrap().to_owned()),
        FileRead::Absent
    );
    let invalid = format!("{}\\in<valid>.sys", dir.path().to_str().unwrap());
    let read = platform::read_driver_image(invalid);
    assert!(
        matches!(&read, FileRead::NotRead(NotRead::Open(_))),
        "{read:?}"
    );
}

/// W2S-F02 regression test (BC-2701): the driver image reads have a place for each thread that reads the X3D
/// driver's version (the inventory snapshot and the Advice refresh): while one read is in progress on another
/// thread, a second one still reads the image (with one place it was skipped as timed out).
#[test]
fn a_driver_image_read_during_another_still_reads_the_image() {
    let dir = TestDir::new("inventory-driver-overlap");
    let windows = perfy_win::oscheck::system_root().unwrap();
    let image = dir.join("driver.sys");
    std::fs::copy(format!(r"{windows}\System32\cmd.exe"), &image).unwrap();
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let (started_tx, started) = std::sync::mpsc::channel::<()>();
    let other = std::thread::spawn(move || {
        read_with_wait(&DRIVER_IMAGE_READS, FILE_WAIT, move || {
            let _ = started_tx.send(());
            let _ = blocked.recv();
            FileRead::Absent
        })
    });
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    let second = platform::read_driver_image(image.to_str().unwrap().to_owned());
    drop(release);
    let first = other.join().unwrap();
    assert!(
        matches!(&second, FileRead::Bytes(b) if b.starts_with(b"MZ")),
        "the second read runs: {:?}",
        std::mem::discriminant(&second)
    );
    assert_eq!(first, FileRead::Absent);
}

#[test]
fn trustees_of_accounts_are_never_written_as_sids() {
    assert_eq!(trustee("S-1-5-11"), "Authenticated Users");
    assert_eq!(trustee("S-1-5-21-1-2-3-1001"), "a local or domain account");
    // Item 447 (BC-3258): a Microsoft Entra ID account.
    assert_eq!(
        trustee("S-1-12-1-1234567890-1234567890-1234567890-1234567890"),
        "a local or domain account"
    );
    assert_eq!(trustee("S-1-5-80-123"), "S-1-5-80-123");
    // Security review of item 447 (F2): only SIDs that name no one are kept as they are.
    for kept in [
        "S-1-5-32-544",
        "S-1-5-18",
        "S-1-15-3-1024-1",
        "S-1-16-12288",
        "S-1-3-1",
    ] {
        assert_eq!(trustee(kept), kept);
    }
    for personal in [
        "S-1-5-83-1-1234567890-1234567890-1234567890-1234567890",
        "S-1-5-5-0-123456",
        "S-1-11-96-3623454863-58364-18864-2661722203-1597581903-1234567890-1234567890",
    ] {
        assert_eq!(trustee(personal), OTHER_ACCOUNT, "{personal}");
    }
    assert_eq!(
        acl_of(Err(secdesc::AclProblem::OwnerNotTrusted(Some(
            "S-1-5-21-1-2-3-1001".to_owned()
        ))))
        .text(),
        "writable by non-admins: owner a local or domain account"
    );
    assert_eq!(acl_of(Ok(())), PathAcl::AdminOnly);
}

#[test]
fn profile_folders_in_path_entries_are_redacted() {
    assert_eq!(
        redact_profile(r"C:\Users\someone\bin"),
        r"C:\Users\<user>\bin"
    );
    assert_eq!(redact_profile(r"c:\users\someone"), r"c:\users\<user>");
    assert_eq!(
        redact_profile(r"C:\Users\Public\bin"),
        r"C:\Users\Public\bin"
    );
    assert_eq!(
        redact_profile(r"C:\Windows\System32"),
        r"C:\Windows\System32"
    );
    assert_eq!(
        split_path(r#"C:\a;;"C:\b c" ; C:\d\"#),
        vec![r"C:\a", r"C:\b c", r"C:\d\"]
    );
}

#[test]
fn facts_replace_control_characters_and_cut_long_values() {
    let mut f = Facts::default();
    f.put("a.b", "x\ny");
    f.put("a.c", &"é".repeat(1000));
    f.put("Bad Key", "v");
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("a.b"), Some("x y"));
    assert!(s.get("a.c").unwrap().len() <= inventory::MAX_VALUE);
    assert_eq!(s.items().len(), 2, "the invalid key is dropped");
}

/// The thread takes a snapshot at start and one per burst of triggers (after the settle time), and stops
/// when dropped.
#[test]
fn the_thread_snapshots_at_start_and_once_per_burst_of_triggers() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let taken = Arc::new(Mutex::new(Vec::new()));
    let (done, wait) = mpsc::channel();
    let sink_taken = Arc::clone(&taken);
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_millis(50),
            max_settle: Duration::from_secs(3600),
            facts_interval: FACTS_INTERVAL,
        },
        |t| Snapshot::new(t, Vec::new()).unwrap(),
        move |s| {
            sink_taken.lock().unwrap().push(s.taken_at);
            let _ = done.send(());
        },
    )
    .unwrap();
    wait.recv_timeout(Duration::from_secs(10))
        .expect("start snapshot");
    let trigger = task.trigger();
    for _ in 0..5 {
        trigger.request();
    }
    wait.recv_timeout(Duration::from_secs(10))
        .expect("burst snapshot");
    drop(task);
    assert_eq!(taken.lock().unwrap().len(), 2, "one snapshot for the burst");
}

/// BC-2944: while the thread is in a snapshot (a read of a slow or stuck device) it takes no trigger; however
/// many arrive meanwhile, at most one per cause waits in its queue, and they still give their snapshot once the
/// read returns.
#[test]
fn triggers_that_arrive_during_a_snapshot_queue_one_message_per_cause() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let (entered_tx, entered) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let (done, wait) = mpsc::channel();
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_millis(20),
            max_settle: Duration::from_secs(3600),
            facts_interval: Duration::from_millis(20),
        },
        move |t| {
            // Every snapshot waits for the test to let it go.
            let _ = entered_tx.send(());
            let _ = gate.lock().unwrap().recv();
            Snapshot::new(t, Vec::new()).unwrap()
        },
        move |_| {
            let _ = done.send(());
        },
    )
    .unwrap();
    entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the start snapshot is being read");
    let trigger = task.trigger();
    for _ in 0..10_000 {
        trigger.request();
        trigger.facts_changed();
    }
    // The thread is still in the read: every trigger sent is either queued or was left out.
    let queued = (
        trigger.queued.event.load(Ordering::SeqCst),
        trigger.queued.facts.load(Ordering::SeqCst),
    );
    assert_eq!(queued, (true, true), "one of each cause waits");
    release.send(()).unwrap();
    wait.recv_timeout(Duration::from_secs(10))
        .expect("start snapshot");
    // The two queued triggers are read together and give one more snapshot; a third would mean more messages.
    entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the triggers give a snapshot");
    release.send(()).unwrap();
    wait.recv_timeout(Duration::from_secs(10))
        .expect("burst snapshot");
    assert!(
        entered.recv_timeout(Duration::from_millis(300)).is_err(),
        "20 000 triggers gave one snapshot"
    );
    drop(release);
    drop(task);
}

/// SG3A-F03: triggers that keep coming faster than the settle time (an agent's facts alternating) do not postpone
/// the snapshot beyond the maximum wait after the first trigger.
#[test]
fn a_stream_of_triggers_gives_a_snapshot_within_the_maximum_wait() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let (done, wait) = mpsc::channel();
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_secs(10),
            max_settle: Duration::from_millis(300),
            facts_interval: FACTS_INTERVAL,
        },
        |t| Snapshot::new(t, Vec::new()).unwrap(),
        move |_| {
            let _ = done.send(());
        },
    )
    .unwrap();
    wait.recv_timeout(Duration::from_secs(10))
        .expect("start snapshot");
    let trigger = task.trigger();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let feeder = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            // Every 50 ms for up to 8 s: far more often than the 10 s settle time.
            for _ in 0..160 {
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                trigger.request();
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };
    let got = wait.recv_timeout(Duration::from_secs(7));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    feeder.join().unwrap();
    assert!(got.is_ok(), "no snapshot while the triggers kept coming");
}

/// A simulated time line for the inventory loop: scripted triggers, and a fact state (a counter) that each facts
/// trigger changes, as the agent hub does before it calls the listener.
struct Simulated {
    now: Duration,
    end: Duration,
    triggers: std::collections::VecDeque<(Duration, Cause)>,
    facts: Arc<Mutex<(Duration, u64)>>,
}

impl Waiter for Simulated {
    fn now(&self) -> Duration {
        self.now
    }

    fn wait(&mut self, timeout: Duration) -> Option<Message> {
        let until = self.now + timeout;
        match self.triggers.front().copied() {
            Some((at, cause)) if at <= until && at < self.end => {
                self.triggers.pop_front();
                self.now = self.now.max(at);
                let mut facts = self.facts.lock().unwrap();
                facts.0 = self.now;
                if cause == Cause::Facts {
                    facts.1 += 1;
                }
                Some(Message::Trigger(cause))
            }
            _ if until >= self.end => {
                self.now = self.end;
                Some(Message::Stop)
            }
            _ => {
                self.now = until;
                self.facts.lock().unwrap().0 = until;
                None
            }
        }
    }
}

/// Runs the inventory loop with production pacing over `end` of simulated time; the snapshots as (time, fact
/// state at that time).
fn simulate(end: Duration, triggers: Vec<(Duration, Cause)>) -> Vec<(Duration, u64)> {
    let facts = Arc::new(Mutex::new((Duration::ZERO, 0)));
    let mut waiter = Simulated {
        now: Duration::ZERO,
        end,
        triggers: triggers.into(),
        facts: Arc::clone(&facts),
    };
    let taken = Arc::new(Mutex::new(Vec::new()));
    let clock = ManualClock::new(Timestamp::from_secs(100));
    let record = Arc::clone(&taken);
    run(
        &mut waiter,
        PACING,
        &clock,
        move |t| {
            record.lock().unwrap().push(*facts.lock().unwrap());
            Snapshot::new(t, Vec::new()).unwrap()
        },
        || None,
        |_| {},
    );
    taken.lock().unwrap().clone()
}

/// SG3AR-F02: an agent that toggles Game Mode every 2 s (or just over the 2 s settle time) for a day gets at most
/// one snapshot per 10 minutes, 144 in the day (each would be stored, as each differs from the previous one).
#[test]
fn agent_facts_toggled_every_2_s_for_a_day_give_at_most_144_snapshots() {
    let day = Duration::from_secs(86_400);
    for spacing_ms in [2000, 2100] {
        let toggles = (0..)
            .map(|i| Duration::from_millis(1000 + spacing_ms * i))
            .take_while(|t| *t < day)
            .map(|t| (t, Cause::Facts))
            .collect();
        let taken = simulate(day, toggles);
        let after_start = &taken[1..];
        assert!(
            after_start.len() <= 144,
            "{} snapshots in a day, toggles every {spacing_ms} ms",
            after_start.len()
        );
        assert!(after_start.len() >= 143, "facts still reach the inventory");
        for pair in after_start.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= FACTS_INTERVAL, "{pair:?}");
        }
    }
}

/// SG3AR-F02: facts that change within the interval are not lost: the next allowed snapshot has the latest state.
#[test]
fn facts_within_the_interval_go_into_the_next_allowed_snapshot() {
    let s = Duration::from_secs;
    let taken = simulate(
        s(1300),
        vec![
            (s(1), Cause::Facts),
            (s(60), Cause::Facts),
            (s(61), Cause::Facts),
        ],
    );
    assert_eq!(
        taken,
        [(s(0), 0), (s(3), 1), (s(603), 3)],
        "start, the first burst after the settle time, then the latest facts 10 minutes later"
    );
}

/// Resume and device-change snapshots are not limited by the facts interval, and include pending facts.
#[test]
fn os_events_are_not_limited_by_the_facts_interval() {
    let s = Duration::from_secs;
    let taken = simulate(
        s(1300),
        vec![
            (s(1), Cause::Facts),
            (s(30), Cause::Facts),
            (s(60), Cause::Event),
            (s(120), Cause::Event),
        ],
    );
    assert_eq!(taken, [(s(0), 0), (s(3), 1), (s(62), 2), (s(122), 2)]);
}

/// Valid anywhere: a real snapshot has valid items and the pagefile, PATH and `.wslconfig` facts, and holds
/// no SID of a local or domain account.
#[test]
fn os_snapshot_reads_every_source_without_privileges() {
    let s = snapshot(Timestamp::from_secs(0));
    for key in [
        "pagefile.mode",
        "path.entries",
        "path.writable",
        "wsl.config",
        "display.count",
        "net.count",
    ] {
        assert!(s.get(key).is_some(), "{key} in {:?}", text(&s));
    }
    assert!(s.items().iter().all(|i| !i.value.contains("S-1-5-21-")));
}

/// This machine: a 4K monitor at 60 Hz (known even while switched off), the RX 9070 with its BAR and VRAM,
/// the integrated GPU while the machine profile says it is on (and none while it says it is switched off), and a
/// PATH whose entries were all checked. Prints the snapshot without the PATH folders (they may name software
/// installed here).
#[test]
fn hw_this_machines_inventory() {
    let start = std::time::Instant::now();
    let s = snapshot(Timestamp::from_secs(0));
    let ms = start.elapsed().as_secs_f64() * 1e3;
    for i in s.items().iter().filter(|i| !i.key.ends_with(".dir")) {
        println!("{} = {}", i.key, i.value);
    }
    println!(
        "inventory snapshot: {} items in {ms:.1} ms",
        s.items().len()
    );
    assert!(
        s.get("display.0.mode")
            .is_some_and(|m| m.starts_with("3840x2160"))
    );
    let dgpu = (0..4)
        .find(|i| s.get(&format!("gpu.{i}.device")) == Some("1002:7550"))
        .expect("the RX 9070");
    assert!(matches!(
        s.get(&format!("gpu.{dgpu}.resizable_bar")),
        Some("on" | "off")
    ));
    assert_eq!(s.get(&format!("gpu.{dgpu}.kind")), Some("discrete"));
    let igpu = (0..4).find(|i| s.get(&format!("gpu.{i}.device")) == Some("1002:13C0"));
    let integrated = (0..4).any(|i| s.get(&format!("gpu.{i}.kind")) == Some("integrated"));
    if machine_profile::this_machine().integrated_gpu_on() {
        let igpu = igpu.expect("the integrated GPU");
        assert_eq!(s.get(&format!("gpu.{igpu}.kind")), Some("integrated"));
        assert!(integrated, "the integrated GPU");
    } else {
        assert!(
            igpu.is_none() && !integrated,
            "the machine profile says the integrated GPU is switched off, but it is listed: set `enabled` in {}",
            machine_profile::path().display()
        );
    }
    assert!(s.get("path.000.acl").is_some());
    let classes: Vec<&str> = (0..8)
        .filter_map(|i| s.get(&format!("disk.{i}.class")))
        .collect();
    assert!(
        classes.contains(&"nvme") && classes.contains(&"hdd"),
        "{classes:?}"
    );
    // C: on the NVMe system disk, D: on the hard disk (sensors.md section 6.1).
    let disk_of = |class: &str| (0..8).find(|i| s.get(&format!("disk.{i}.class")) == Some(class));
    let nvme = disk_of("nvme").expect("the NVMe disk");
    let hdd = disk_of("hdd").expect("the hard disk");
    assert!(
        s.get(&format!("disk.{nvme}.volumes"))
            .is_some_and(|v| v.split(' ').any(|l| l == "C:"))
    );
    assert_eq!(s.get(&format!("disk.{nvme}.system")), Some("yes"));
    assert!(
        s.get(&format!("disk.{hdd}.volumes"))
            .is_some_and(|v| v.split(' ').any(|l| l == "D:"))
    );
    assert_eq!(s.get(&format!("disk.{hdd}.system")), None);
    // PG-03: the buses of the profile's fixed drives.
    assert_eq!(
        (
            s.get(&format!("disk.{nvme}.bus")),
            s.get(&format!("disk.{hdd}.bus"))
        ),
        (Some("nvme"), Some("sata"))
    );
    assert!(s.get("cpu.name").is_some_and(|c| c.contains("9950X3D")));
    assert_eq!(s.get("memory.count"), Some("2"));
}

fn ace(kind: u8, flags: u8, mask: u32, sid: &str) -> secdesc::Ace {
    secdesc::Ace {
        kind,
        flags,
        mask,
        sid: Some(sid.to_owned()),
    }
}

fn descriptor(owner: &str, dacl: Vec<secdesc::Ace>) -> secdesc::Descriptor {
    secdesc::Descriptor {
        owner: Some(owner.to_owned()),
        dacl: Some(dacl),
    }
}

/// A folder only a service SID can write (besides administrators) is reported as such, not as a D8 problem;
/// any user-level writer, an untrusted owner or an unknown entry type keeps the folder `Writable`.
#[test]
fn service_only_writers_are_told_apart_from_user_writers() {
    const SERVICE: &str = "S-1-5-80-1-2-3-4-5";
    const FULL: u32 = 0x001F_01FF;
    const READ: u32 = 0x0012_00A9;
    let service_only = descriptor(
        secdesc::ADMINISTRATORS,
        vec![
            ace(0, 0, FULL, secdesc::SYSTEM),
            ace(0, 0, READ, secdesc::AUTHENTICATED_USERS),
            ace(0, 0, FULL, SERVICE),
            ace(0, 0, FULL, SERVICE),
        ],
    );
    assert_eq!(
        service_writers(&service_only),
        Some(vec![SERVICE.to_owned()])
    );
    let mut with_user = service_only.clone();
    with_user
        .dacl
        .as_mut()
        .unwrap()
        .push(ace(0, 0, 0x0001_0116, secdesc::AUTHENTICATED_USERS));
    assert_eq!(service_writers(&with_user), None);
    let mut untrusted_owner = service_only.clone();
    untrusted_owner.owner = Some(SERVICE.to_owned());
    assert_eq!(service_writers(&untrusted_owner), None);
    let mut unknown_type = service_only.clone();
    unknown_type
        .dacl
        .as_mut()
        .unwrap()
        .push(ace(0x11, 0, FULL, secdesc::SYSTEM));
    assert_eq!(service_writers(&unknown_type), None);
    let inherit_only_service = descriptor(
        secdesc::SYSTEM,
        vec![
            ace(0, 0x08, FULL, SERVICE),
            ace(1, 0, FULL, secdesc::AUTHENTICATED_USERS),
        ],
    );
    assert_eq!(
        service_writers(&inherit_only_service),
        None,
        "no effective service writer"
    );
}

#[test]
fn path_items_count_service_only_folders_apart_from_writable_ones() {
    let mut facts = Facts::default();
    path_items(
        &mut facts,
        &[
            (
                r"C:\a".to_owned(),
                PathAcl::Writable("Authenticated Users".to_owned()),
            ),
            (
                r"C:\b".to_owned(),
                PathAcl::ServiceOnly("S-1-5-80-1".to_owned()),
            ),
            (r"C:\c".to_owned(), PathAcl::AdminOnly),
        ],
    );
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("path.writable"), Some("1"));
    assert_eq!(s.get("path.service_writable"), Some("1"));
    assert_eq!(
        s.get("path.001.acl"),
        Some("writable by service accounts only: S-1-5-80-1")
    );
}

// --- Missing PATH folders: the nearest existing parent (D8, DEC-85) ----------------------------------------

/// `C:\` as on Windows 11 (read here on 2026-10-04): TrustedInstaller owner, `(A;;LC;;;AU)` (create folders,
/// this folder only), `(A;OICIIO;SDGXGWGR;;;AU)` (Modify on children only), SYSTEM and Administrators full
/// control, Users read and execute.
fn drive_root() -> secdesc::Descriptor {
    descriptor(
        secdesc::TRUSTED_INSTALLER,
        vec![
            ace(0, 0, 0x0000_0004, secdesc::AUTHENTICATED_USERS),
            ace(0, 0x0B, 0xE001_0000, secdesc::AUTHENTICATED_USERS),
            ace(0, 0x03, 0x001F_01FF, secdesc::SYSTEM),
            ace(0, 0x03, 0x001F_01FF, secdesc::ADMINISTRATORS),
            ace(0, 0x03, 0x0012_00A9, "S-1-5-32-545"),
        ],
    )
}

/// `C:\Program Files`-like: only administrators may create a subfolder.
fn program_files() -> secdesc::Descriptor {
    descriptor(
        secdesc::TRUSTED_INSTALLER,
        vec![
            ace(0, 0, 0x001F_01FF, secdesc::TRUSTED_INSTALLER),
            ace(0, 0, 0x0013_01BF, secdesc::SYSTEM),
            ace(0, 0, 0x0013_01BF, secdesc::ADMINISTRATORS),
            ace(0, 0, 0x0012_00A9, "S-1-5-32-545"),
        ],
    )
}

/// The folders that exist, by path; every other path does not exist; `Err` stands for an unreadable one.
fn tree(
    existing: &[(&str, Result<secdesc::Descriptor, &str>)],
) -> impl Fn(&str) -> Result<Option<secdesc::Descriptor>, String> {
    let existing: Vec<(String, Result<secdesc::Descriptor, String>)> = existing
        .iter()
        .map(|(p, d)| ((*p).to_owned(), d.clone().map_err(str::to_owned)))
        .collect();
    move |p: &str| match existing.iter().find(|(e, _)| e == p) {
        Some((_, Ok(d))) => Ok(Some(d.clone())),
        Some((_, Err(why))) => Err(why.clone()),
        None => Ok(None),
    }
}

/// DEC-188 review: a drive root that is itself a PATH entry counts add-file, since a file planted there is found
/// by name; the Windows 11 root (create folders only) stays admin-only, the Windows Sandbox root (Modify for
/// Authenticated Users, `(A;OICI;0x1301bf;;;AU)`) is writable. The services' ancestor rule ignores both.
#[test]
fn a_drive_root_path_entry_counts_the_right_to_add_files() {
    let local = |_: &str| Ok(());
    assert_eq!(
        check_dir_with(r"C:\", local, tree(&[(r"C:\", Ok(drive_root()))])).text(),
        "admin-only"
    );
    let sandbox = descriptor(
        secdesc::TRUSTED_INSTALLER,
        vec![
            ace(0, 0x03, 0x0013_01BF, secdesc::AUTHENTICATED_USERS),
            ace(0, 0x03, 0x001F_01FF, secdesc::SYSTEM),
            ace(0, 0x03, 0x001F_01FF, secdesc::ADMINISTRATORS),
        ],
    );
    let text = check_dir_with(r"C:\", local, tree(&[(r"C:\", Ok(sandbox.clone()))])).text();
    assert!(text.contains("Authenticated Users"), "{text}");
    assert_eq!(secdesc::admin_only(&sandbox, true), Ok(()));
}

#[test]
fn a_missing_folder_in_the_drive_root_is_creatable_by_authenticated_users() {
    let check = check_parent(r"C:\Tools\bin", tree(&[(r"C:\", Ok(drive_root()))]));
    assert_eq!(
        check.parent.as_deref(),
        Some(r"C:\"),
        "nested: the Tools folder is missing too"
    );
    assert_eq!(
        check.acl.text(),
        "creatable by non-admins: Authenticated Users (0x00000004)"
    );
}

#[test]
fn a_missing_folder_under_an_admin_only_parent_is_not_creatable() {
    let check = check_parent(
        r"C:\Program Files\Vendor\bin",
        tree(&[
            (r"C:\", Ok(drive_root())),
            (r"C:\Program Files", Ok(program_files())),
        ]),
    );
    assert_eq!(check.parent.as_deref(), Some(r"C:\Program Files"));
    assert_eq!(check.acl, ParentAcl::AdminOnly);
}

#[test]
fn an_unreadable_parent_is_reported_with_its_reason_and_never_skipped() {
    let check = check_parent(
        r"C:\Locked\bin",
        tree(&[
            (r"C:\", Ok(drive_root())),
            (r"C:\Locked", Err("access denied")),
        ]),
    );
    assert_eq!(check.parent.as_deref(), Some(r"C:\Locked"));
    assert_eq!(check.acl.text(), "unreadable: access denied");
}

#[test]
fn entries_without_an_existing_ancestor_have_no_parent() {
    for dir in [r"Q:\Tools\bin", r"Q:\", "bin", r"relative\bin"] {
        let check = check_parent(dir, tree(&[(r"C:\", Ok(drive_root()))]));
        assert_eq!(
            check,
            ParentCheck {
                parent: None,
                acl: ParentAcl::NoParent
            },
            "{dir}"
        );
    }
    assert_eq!(ancestors(r"C:\A\B\"), [r"C:\A", r"C:\"]);
}

#[test]
fn a_parent_only_a_service_may_create_in_is_told_apart() {
    const SERVICE: &str = "S-1-5-80-1-2-3-4-5";
    let mut d = program_files();
    d.dacl
        .as_mut()
        .unwrap()
        .push(ace(0, 0, 0x0000_0004, SERVICE));
    assert_eq!(
        parent_acl_of(&d),
        ParentAcl::ServiceOnly(SERVICE.to_owned())
    );
    let mut owned = program_files();
    owned.owner = Some("S-1-5-21-1-2-3-1001".to_owned());
    assert_eq!(
        parent_acl_of(&owned).text(),
        "creatable by non-admins: owner a local or domain account"
    );
    let mut odd = program_files();
    odd.dacl
        .as_mut()
        .unwrap()
        .push(ace(0x11, 0, 0x0000_0004, secdesc::SYSTEM));
    assert_eq!(
        parent_acl_of(&odd).text(),
        "unreadable: unknown ACE type 17"
    );
}

#[test]
fn path_items_record_the_parent_of_missing_folders_only() {
    let mut facts = Facts::default();
    path_items(
        &mut facts,
        &[
            (r"C:\a".to_owned(), PathAcl::AdminOnly),
            (
                r"C:\Users\someone\missing\bin".to_owned(),
                PathAcl::Missing(ParentCheck {
                    parent: Some(r"C:\Users\someone".to_owned()),
                    acl: ParentAcl::Creatable("owner a local or domain account".to_owned()),
                }),
            ),
            (
                r"Q:\bin".to_owned(),
                PathAcl::Missing(ParentCheck {
                    parent: None,
                    acl: ParentAcl::NoParent,
                }),
            ),
        ],
    );
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("path.000.parent"), None);
    assert_eq!(
        s.get("path.001.parent"),
        Some(r"C:\Users\<user>"),
        "redacted"
    );
    assert_eq!(
        s.get("path.001.parent_acl"),
        Some("creatable by non-admins: owner a local or domain account")
    );
    assert_eq!(s.get("path.002.parent"), None);
    assert_eq!(
        s.get("path.002.parent_acl"),
        Some("no existing parent folder")
    );
    assert_eq!(s.get("path.missing"), Some("2"));
}

/// Real folders: a missing folder two levels under a fresh temporary folder (owned by the test's user) is
/// judged on that folder, which the user may create subfolders in.
#[test]
fn os_a_missing_folder_is_judged_on_its_nearest_existing_parent() {
    let dir = TestDir::new("path-parent");
    let root = dir.path().to_str().unwrap().to_owned();
    let missing = format!(r"{root}\absent\bin");
    let PathAcl::Missing(check) = check_dir(&missing) else {
        panic!("{missing} should be missing");
    };
    assert_eq!(check.parent.as_deref(), Some(root.as_str()));
    assert_eq!(
        check.acl.text(),
        "creatable by non-admins: owner a local or domain account"
    );
    assert!(!std::path::Path::new(&missing).exists(), "nothing created");
}

/// The real ACL of the system drive's root, read and never written: on Windows 11 Authenticated Users may
/// create folders there (`(A;;LC;;;AU)`), so a missing machine PATH folder directly under it is a D8
/// Warning, while the root itself stays admin-only for the writable-folder check.
#[test]
fn os_authenticated_users_may_create_folders_in_the_system_drive_root() {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let root = format!(r"{drive}\");
    let d = folder_descriptor(&root).unwrap().expect("the root exists");
    assert_eq!(
        parent_acl_of(&d).text(),
        "creatable by non-admins: Authenticated Users (0x00000004)"
    );
    assert_eq!(check_dir(&root), PathAcl::AdminOnly);
}

// --- Network PATH entries are never opened (BC-74) --------------------------------------------------------

/// A descriptor reader that fails the test when called: the file system must not be reached.
fn never(path: &str) -> Result<Option<secdesc::Descriptor>, String> {
    panic!("the file system was asked for {path}")
}

#[test]
fn network_path_entries_never_reach_the_file_system() {
    for dir in [
        r"\\127.0.0.1\c$",
        r"\\127.0.0.1\c$\Tools\bin",
        r"\\?\UNC\127.0.0.1\c$\bin",
        r"\\.\UNC\127.0.0.1\c$\bin",
        "//127.0.0.1/c$/bin",
    ] {
        assert_eq!(
            check_dir_with(dir, netpath::check, never).text(),
            "network path: not checked",
            "{dir}"
        );
    }
    // A mapped network drive: only its drive type is asked.
    let remote = |p: &str| netpath::check_with(p, |_| netpath::DRIVE_REMOTE);
    assert_eq!(
        check_dir_with(r"Z:\Tools\bin", remote, never).text(),
        "network path: not checked"
    );
}

#[test]
fn device_and_relative_path_entries_are_not_opened_either() {
    for (dir, text) in [
        (
            r"\\?\GLOBALROOT\Device\Mup\127.0.0.1\c$",
            "device path: not checked",
        ),
        (r"\\.\pipe\x", "device path: not checked"),
        (r"\??\C:\bin", "device path: not checked"),
        ("bin", "relative path: not checked"),
        (r"\Tools", "relative path: not checked"),
        ("C:Tools", "relative path: not checked"),
    ] {
        assert_eq!(
            check_dir_with(dir, netpath::check, never).text(),
            text,
            "{dir}"
        );
    }
}

#[test]
fn a_profile_on_the_network_is_never_read_for_its_wslconfig() {
    let calls = std::cell::Cell::new(0);
    let counting = |p: &str| {
        calls.set(calls.get() + 1);
        netpath::check_with(p, |_| netpath::DRIVE_REMOTE)
    };
    assert_eq!(
        wslconfig_value_with(Some(r"\\127.0.0.1\c$\Users\x"), netpath::check),
        "network path: not checked"
    );
    assert_eq!(
        wslconfig_value_with(Some(r"H:\profile"), counting),
        "network path: not checked"
    );
    assert_eq!(calls.get(), 1, "the check runs first, once");
    assert_eq!(wslconfig_value_with(None, never_local), "no user profile");
}

fn never_local(path: &str) -> Result<(), netpath::NotLocal> {
    panic!("no path to check, got {path}")
}

/// AGENTS.md §15: a snapshot that panics is skipped and the thread takes the next one; a snapshot stuck in a
/// read does not hold the drop longer than [`STOP_WAIT`].
#[test]
fn a_panicking_snapshot_is_skipped_and_a_stuck_one_does_not_hold_the_stop() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (done, wait) = mpsc::channel();
    let take_calls = Arc::clone(&calls);
    let (release, stuck) = mpsc::channel::<()>();
    let stuck = Mutex::new(stuck);
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_millis(50),
            max_settle: Duration::from_secs(3600),
            facts_interval: FACTS_INTERVAL,
        },
        move |t| {
            match take_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => std::panic::panic_any("injected fault: inventory"),
                2 => {
                    // Stuck until released (after the drop returned).
                    let _ = stuck.lock().unwrap().recv();
                }
                _ => {}
            }
            Snapshot::new(t, Vec::new()).unwrap()
        },
        move |s| {
            let _ = done.send(s.taken_at);
        },
    )
    .unwrap();
    let trigger = task.trigger();
    trigger.request();
    let after_panic = wait.recv_timeout(Duration::from_secs(10));
    trigger.request();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while calls.load(std::sync::atomic::Ordering::SeqCst) < 3 {
        assert!(
            std::time::Instant::now() < end,
            "the third snapshot did not start"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = std::time::Instant::now();
    drop(task);
    let waited = started.elapsed();
    let _ = release.send(());
    assert_eq!(
        (
            after_panic.is_ok(),
            waited < STOP_WAIT + Duration::from_secs(2)
        ),
        (true, true),
        "the triggered snapshot after the panic arrived; the drop waited {waited:?}"
    );
}

/// LC-06: the volatile families are read again on this machine and replace those of the previous snapshot, taken
/// at the new time; every other fact of the previous snapshot stays as it was, `.wslconfig` too (N3L-F07: the
/// service cannot read the user's profile, so only the snapshot reads it).
#[test]
fn os_a_refresh_replaces_the_volatile_families_and_keeps_every_other_fact() {
    let previous = Snapshot::new(
        Timestamp::from_secs(1_000),
        [
            ("cpu.name", "Example CPU"),
            ("x3d.service", "an old value"),
            ("power.plan", "an old value"),
            ("pagefile.mode", "an old value"),
            ("path.entries", "99"),
            ("path.099.dir", r"C:\Old\Dir"),
            ("wsl.config", "an old value"),
            ("game_mode", "on"),
        ]
        .iter()
        .map(|(k, v)| Item::new(k, v).unwrap())
        .collect(),
    )
    .unwrap();
    let fresh = refresh_volatile(&previous, Timestamp::from_secs(2_000));
    assert_eq!(fresh.taken_at, Timestamp::from_secs(2_000));
    assert_eq!(fresh.get("cpu.name"), Some("Example CPU"));
    assert_eq!(fresh.get("game_mode"), Some("on"), "the agent's fact stays");
    assert_eq!(
        fresh.get("wsl.config"),
        Some("an old value"),
        "not read again"
    );
    for stale in ["x3d.service", "power.plan", "pagefile.mode"] {
        assert_ne!(fresh.get(stale), Some("an old value"), "{stale}");
    }
    assert_eq!(fresh.get("path.099.dir"), None, "an old PATH entry is gone");
    assert!(fresh.get("power.plan").is_some() || fresh.get("power.error").is_some());
}

/// Item 261: the times of the snapshots over `end` of simulated time without triggers, when the first
/// `not_read` snapshots leave their GPU part not read (a settle time of the D3DKMT calls) and the settle time ends
/// 12 s after each.
fn simulate_gpu_not_read(end: Duration, not_read: usize) -> Vec<Duration> {
    let facts = Arc::new(Mutex::new((Duration::ZERO, 0)));
    let now = Arc::clone(&facts);
    let settle_end = Arc::new(Mutex::new(Duration::ZERO));
    let settle_start = Arc::clone(&settle_end);
    let mut waiter = Simulated {
        now: Duration::ZERO,
        end,
        triggers: std::collections::VecDeque::new(),
        facts: Arc::clone(&facts),
    };
    let times = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&times);
    let clock = ManualClock::new(Timestamp::from_secs(100));
    run(
        &mut waiter,
        PACING,
        &clock,
        move |t| {
            let mut times = record.lock().unwrap();
            times.push(facts.lock().unwrap().0);
            let mut items = Facts::default();
            items.put("os.build", "26100");
            if times.len() <= not_read {
                items.put("gpu.error", GPU_NOT_READ);
                *settle_start.lock().unwrap() = facts.lock().unwrap().0 + Duration::from_secs(12);
            } else {
                items.put("gpu.count", "1");
            }
            items.into_snapshot(t)
        },
        || {
            let at = now.lock().unwrap().0;
            let end = *settle_end.lock().unwrap();
            (at < end).then(|| end - at)
        },
        |_| {},
    );
    times.lock().unwrap().clone()
}

/// Item 261: a snapshot taken during a settle time of the D3DKMT calls is followed by another once it is over
/// (just after its end, not an hour later), and again while the GPU part is not read; once it is read, the pacing
/// is as before.
#[test]
fn a_snapshot_whose_gpu_part_was_not_read_is_taken_again_after_the_settle_time() {
    let s = Duration::from_secs;
    let hour = s(3_600);
    assert_eq!(
        (
            simulate_gpu_not_read(s(3_000), 0),
            simulate_gpu_not_read(s(3_000), 2),
            simulate_gpu_not_read(hour + s(100), 2).last().copied()
        ),
        (
            vec![s(0)],
            vec![s(0), ms(12_050), ms(24_100)],
            Some(hour + ms(24_100))
        ),
        "one snapshot without it; at 0 s and just after each settle time with it, then hourly"
    );
}

/// Item 261: the GPU part during a settle time of the D3DKMT calls makes no call and says why; an enumeration
/// that fails says so too and starts the settle time; the other facts of the snapshot are written either way.
#[test]
fn the_gpu_part_waits_for_the_settle_time_and_the_other_facts_are_read() {
    use crate::providers::gpu_settle::{BASE, CAP, QUIET};
    type Seen = (usize, Option<String>, Option<String>, bool, bool);
    let gate = Gate::new(BASE, CAP, QUIET);
    let part = |gate: &Gate, read: Result<Vec<GpuRead>, perfy_win::Error>| -> Seen {
        let calls = std::cell::Cell::new(0);
        let mut facts = Facts::default();
        facts.put("os.build", "26100");
        gpu_part(&mut facts, gate, || {
            calls.set(calls.get() + 1);
            read
        });
        facts.put("disk.count", "1");
        let snapshot = facts.into_snapshot(Timestamp::from_secs(1));
        (
            calls.get(),
            snapshot.get("gpu.error").map(str::to_owned),
            snapshot.get("gpu.count").map(str::to_owned),
            snapshot.get("os.build").is_some() && snapshot.get("disk.count").is_some(),
            gpu_not_read(&snapshot),
        )
    };
    let failure = perfy_win::Error::Timeout { api: "test" };
    let healthy = part(&gate, Ok(Vec::new()));
    let failed = part(&gate, Err(failure.clone()));
    let settling = gate.settling();
    let during = part(&gate, Ok(Vec::new()));
    gate.end();
    let after = part(&gate, Ok(Vec::new()));
    let read: Seen = (1, None, Some("0".to_owned()), true, false);
    assert_eq!(
        (healthy, failed, settling, during, after),
        (
            read.clone(),
            (
                1,
                Some(format!("{GPU_NOT_READ}: {failure}")),
                None,
                true,
                true
            ),
            true,
            (0, Some(GPU_NOT_READ.to_owned()), None, true, true),
            read
        )
    );
}

/// Item 261: a GPU part scripted on the simulated time line of [`Simulated`].
struct GpuScript {
    /// The settle times of the D3DKMT calls, `[start, end)`; an enumeration that fails adds one of [`BASE`] from
    /// its time (the gate's doubling is left out).
    settles: Vec<(Duration, Duration)>,
    /// The number of GPUs each enumeration lists, in order, the last one repeated; `None`: it fails.
    reads: Vec<Option<usize>>,
    /// Device-change triggers.
    triggers: Vec<Duration>,
    end: Duration,
}

/// What a [`GpuScript`] gave.
#[derive(Debug, Default)]
struct GpuRun {
    /// The times of the snapshots taken.
    taken: Vec<Duration>,
    /// The snapshots the sink received, with the time.
    sunk: Vec<(Duration, Snapshot)>,
    /// Enumerations made during a settle time (none is allowed).
    calls_while_settling: usize,
}

const BASE: Duration = crate::providers::gpu_settle::BASE;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn scripted_left(settles: &[(Duration, Duration)], at: Duration) -> Option<Duration> {
    settles
        .iter()
        .find(|(start, end)| *start <= at && at < *end)
        .map(|(_, end)| *end - at)
}

fn scripted_gpu(i: usize) -> GpuRead {
    GpuRead {
        entity: perfy_model::identity::EntityKey::gpu(&format!(r"PCI\VEN_1002&DEV_744C\{i}"))
            .unwrap(),
        ven_dev: Some((0x1002, 0x744C)),
        vram: Some(16 * GIB),
        largest_bar: Some(16 * GIB),
        kind: Some("discrete"),
        hags: Some(true),
        name: Some("GPU".to_owned()),
    }
}

/// Runs the inventory loop over `script` with the scripted enumeration, through this test's own gate, which settles
/// whenever the script says so.
fn simulate_gpu_part(script: GpuScript) -> GpuRun {
    simulate_gpu_part_panicking(script, usize::MAX)
}

/// [`simulate_gpu_part`] where every snapshot after the first `fine` ones panics (fault battery, "panic").
fn simulate_gpu_part_panicking(script: GpuScript, fine: usize) -> GpuRun {
    use crate::providers::gpu_settle::{CAP, QUIET};
    let facts = Arc::new(Mutex::new((Duration::ZERO, 0)));
    let mut waiter = Simulated {
        now: Duration::ZERO,
        end: script.end,
        triggers: script.triggers.iter().map(|t| (*t, Cause::Event)).collect(),
        facts: Arc::clone(&facts),
    };
    let now = || facts.lock().unwrap().0;
    let settles = Mutex::new(script.settles);
    let reads = Mutex::new((script.reads, 0usize));
    let gate = Gate::new(BASE, CAP, QUIET);
    let out = Mutex::new(GpuRun::default());
    let clock = ManualClock::new(Timestamp::from_secs(100));
    run(
        &mut waiter,
        PACING,
        &clock,
        |t| {
            let at = now();
            let mut out = out.lock().unwrap();
            out.taken.push(at);
            if out.taken.len() > fine {
                drop(out);
                #[allow(clippy::panic)]
                {
                    panic!("injected fault");
                }
            }
            let settling = scripted_left(&settles.lock().unwrap(), at).is_some();
            if settling {
                gate.start();
            } else {
                gate.end();
            }
            let mut items = Facts::default();
            items.put("os.build", &out.taken.len().to_string());
            let mut failed = false;
            gpu_part(&mut items, &gate, || {
                out.calls_while_settling += usize::from(settling);
                let mut reads = reads.lock().unwrap();
                let (list, next) = &mut *reads;
                let read = list[(*next).min(list.len() - 1)];
                *next += 1;
                read.map(|n| (0..n).map(scripted_gpu).collect())
                    .ok_or_else(|| {
                        failed = true;
                        perfy_win::Error::Timeout { api: "test" }
                    })
            });
            if failed {
                settles.lock().unwrap().push((at, at + BASE));
            }
            items.put("disk.count", "1");
            items.into_snapshot(t)
        },
        || scripted_left(&settles.lock().unwrap(), now()),
        |snapshot| out.lock().unwrap().sunk.push((now(), snapshot)),
    );
    out.into_inner().unwrap()
}

/// One snapshot the sink received ([`sunk_summary`]).
type Sunk = (u128, Option<String>, Option<String>, Option<String>, bool);

/// Per snapshot the sink received: its time in ms, `gpu.count`, `gpu.error` and `os.build` (the number of the
/// snapshot taken: the other facts are fresh), and whether `disk.count` is there.
fn sunk_summary(run: &GpuRun) -> Vec<Sunk> {
    let get = |s: &Snapshot, k: &str| s.get(k).map(str::to_owned);
    run.sunk
        .iter()
        .map(|(at, s)| {
            (
                at.as_millis(),
                get(s, "gpu.count"),
                get(s, "gpu.error"),
                get(s, "os.build"),
                s.get("disk.count").is_some(),
            )
        })
        .collect()
}

fn gpus(n: &str, build: &str, at: u128) -> Sunk {
    (at, Some(n.to_owned()), None, Some(build.to_owned()), true)
}

/// Item 261, BC-784: a snapshot taken during a settle time carries the GPU facts read last, so the store sees no
/// removal of them; its other facts are the ones just read; the GPU part is read again just after the settle
/// time, with no enumeration during it.
#[test]
fn a_snapshot_during_a_settle_time_carries_the_last_gpu_facts() {
    let run = simulate_gpu_part(GpuScript {
        settles: vec![(Duration::from_secs(100), Duration::from_secs(130))],
        reads: vec![Some(2)],
        triggers: vec![Duration::from_secs(100)],
        end: Duration::from_secs(1_000),
    });
    let first = run.sunk[0]
        .1
        .items()
        .iter()
        .filter(|i| i.key.starts_with("gpu."));
    let first: Vec<&Item> = first.collect();
    let same_gpu_facts = run.sunk.iter().all(|(_, s)| {
        s.items()
            .iter()
            .filter(|i| i.key.starts_with("gpu."))
            .collect::<Vec<_>>()
            == first
    });
    assert_eq!(
        (sunk_summary(&run), same_gpu_facts, run.calls_while_settling),
        (
            vec![
                gpus("2", "1", 0),
                gpus("2", "2", 102_000),
                gpus("2", "3", 130_050)
            ],
            true,
            0
        )
    );
}

/// Item 261: the first snapshot after the start, taken during a settle time with no GPU part read before, is held
/// back and the snapshot that reads the GPU part just after the settle time is sunk instead.
#[test]
fn the_first_snapshot_during_a_settle_time_is_held_back_until_the_gpu_part_is_read() {
    let run = simulate_gpu_part(GpuScript {
        settles: vec![(Duration::ZERO, Duration::from_secs(10))],
        reads: vec![Some(1)],
        triggers: Vec::new(),
        end: Duration::from_secs(1_000),
    });
    assert_eq!(
        (sunk_summary(&run), run.taken, run.calls_while_settling),
        (vec![gpus("1", "2", 10_050)], vec![ms(0), ms(10_050)], 0)
    );
}

/// Item 261: a first snapshot whose GPU part cannot be read within the bound is sunk with the error at the bound,
/// as a failed enumeration was before the settle gate; the hourly snapshot then reads it.
#[test]
fn a_first_snapshot_whose_gpu_part_stays_unread_is_sunk_with_the_error_after_the_bound() {
    let hour = Duration::from_secs(3_600);
    let run = simulate_gpu_part(GpuScript {
        settles: vec![(Duration::ZERO, hour)],
        reads: vec![Some(1)],
        triggers: Vec::new(),
        end: hour + Duration::from_secs(100),
    });
    assert_eq!(
        (sunk_summary(&run), run.taken),
        (
            vec![
                (
                    300_000,
                    None,
                    Some(GPU_NOT_READ.to_owned()),
                    Some("1".to_owned()),
                    true
                ),
                gpus("1", "2", 3_600_000)
            ],
            vec![ms(0), hour]
        )
    );
}

/// The settle times of a gate that a GPU whose temperature read is slow (150 ms) every time keeps in a cycle: the
/// temperature provider reads at each whole second plus 850 ms, and its first read after a settle time starts the
/// next one (10, 20, 40 s, then 60 s each); the first runs from 0.
fn settle_cycle(end: Duration) -> Vec<(Duration, Duration)> {
    use crate::providers::gpu_settle::CAP;
    let mut settles = Vec::new();
    let mut start = Duration::ZERO;
    let mut wait = BASE;
    while start < end {
        let over = start + wait;
        settles.push((start, over));
        let tick = (over.as_millis() as u64)
            .saturating_sub(850)
            .div_ceil(1_000)
            * 1_000
            + 850;
        start = ms(tick + 150);
        wait = (wait * 2).min(CAP);
    }
    settles
}

/// Item 261: with the gate settling in a cycle, the GPU part is read in the gap after a settle time (the retry
/// waits for its end, not for its end plus 2 s), no snapshot without the GPU facts reaches the sink, and the
/// retries stay few.
#[test]
fn a_gpu_whose_read_is_slow_every_time_still_gets_its_gpu_part_read() {
    let end = Duration::from_secs(9_000);
    let run = simulate_gpu_part(GpuScript {
        settles: settle_cycle(end),
        reads: vec![Some(1)],
        triggers: Vec::new(),
        end,
    });
    let without_gpus = run
        .sunk
        .iter()
        .filter(|(_, s)| s.get("gpu.count") != Some("1"))
        .count();
    assert_eq!(
        (
            without_gpus,
            run.sunk.first().map(|(at, _)| *at),
            run.taken.len(),
            run.calls_while_settling
        ),
        (0, Some(ms(10_050)), 5, 0),
        "{:?}",
        run.taken
    );
}

/// Item 261, BC-91: the retries after a snapshot whose GPU part was not read are bounded: three failed
/// enumerations, or the bound of the waits for a settle time that does not end; the hourly period resumes after,
/// and an hourly snapshot that fails again has its own three retries.
#[test]
fn the_retries_stop_after_the_bound_and_the_hourly_period_resumes() {
    let s = Duration::from_secs;
    let failing = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: vec![Some(1), None],
        triggers: Vec::new(),
        end: s(7_300),
    });
    let settling = simulate_gpu_part(GpuScript {
        settles: vec![(s(3_000), s(4_600))],
        reads: vec![Some(1)],
        triggers: Vec::new(),
        end: s(7_300),
    });
    let all_with_gpus = |run: &GpuRun| {
        run.sunk
            .iter()
            .all(|(_, s)| s.get("gpu.count") == Some("1"))
    };
    assert_eq!(
        (
            all_with_gpus(&failing),
            failing.taken,
            all_with_gpus(&settling),
            settling.taken
        ),
        (
            true,
            vec![
                ms(0),
                s(3_600),
                ms(3_610_050),
                ms(3_620_100),
                ms(3_630_150),
                ms(7_230_150),
                ms(7_240_200),
                ms(7_250_250),
                ms(7_260_300)
            ],
            true,
            vec![ms(0), s(3_600), s(7_200)]
        )
    );
}

/// The changes of the `gpu` family from each sunk snapshot to the next, as `key: old -> new` (what the store
/// would record as change events; the other facts change at every simulated snapshot).
fn gpu_changes(run: &GpuRun) -> Vec<Vec<String>> {
    run.sunk
        .windows(2)
        .map(|pair| {
            inventory::diff(&pair[0].1, &pair[1].1)
                .into_iter()
                .filter(|c| inventory::in_any_family(&c.key, &GPU_FAMILY))
                .map(|c| format!("{}: {:?} -> {:?}", c.key, c.old, c.new))
                .collect()
        })
        .collect()
}

/// BC-784 (the review of 5720eb12): a failed enumeration that the next retry recovers from adds no item; the
/// snapshot between carries the GPU facts read last and nothing else changes in the `gpu` family.
#[test]
fn a_short_gpu_failure_records_no_item() {
    let run = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: vec![Some(1), None, Some(1)],
        triggers: vec![Duration::from_secs(100)],
        end: Duration::from_secs(1_000),
    });
    assert_eq!(
        (sunk_summary(&run), gpu_changes(&run)),
        (
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_050)
            ],
            vec![Vec::<String>::new(); 2]
        )
    );
}

/// BC-784 (the review of 5720eb12): an enumeration that keeps failing after a good start is recorded. Once the
/// retries of an episode end without a read, the snapshots keep the GPU facts and carry `gpu.error` with the time
/// of the last read, the same text in every snapshot (one change when it appears, none after, a later episode
/// included); the first enumeration that succeeds removes it and stores its own change (a second GPU).
#[test]
fn a_gpu_failure_that_outlasts_the_retries_is_recorded_once_until_a_read() {
    let s = Duration::from_secs;
    let mut reads = vec![Some(1)];
    reads.extend([None; 8]);
    reads.push(Some(2));
    let run = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads,
        triggers: Vec::new(),
        end: s(11_000),
    });
    let stale = format!(
        "{GPU_STALE} 1970-01-01T00:01:40.000Z: {}; the GPU facts are those of that read",
        perfy_win::Error::Timeout { api: "test" }
    );
    let with = |build: &str, at: u128| {
        (
            at,
            Some("1".to_owned()),
            Some(stale.clone()),
            Some(build.to_owned()),
            true,
        )
    };
    let added = vec![format!("gpu.error: None -> Some({stale:?})")];
    let none = Vec::<String>::new();
    let changes = gpu_changes(&run);
    assert_eq!(
        (sunk_summary(&run), &changes[..8]),
        (
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 3_600_000),
                gpus("1", "3", 3_610_050),
                gpus("1", "4", 3_620_100),
                with("5", 3_630_150),
                with("6", 7_230_150),
                with("7", 7_240_200),
                with("8", 7_250_250),
                with("9", 7_260_300),
                gpus("2", "10", 10_860_300),
            ],
            &[
                none.clone(),
                none.clone(),
                none.clone(),
                added,
                none.clone(),
                none.clone(),
                none.clone(),
                none
            ][..]
        )
    );
    let last = &changes[8];
    assert!(
        last.contains(&format!("gpu.error: Some({stale:?}) -> None"))
            && last.contains(&"gpu.count: Some(\"1\") -> Some(\"2\")".to_owned()),
        "{last:?}"
    );
}

/// Item 261, item 471: an enumeration that succeeds with one GPU fewer is stored as a change once the episode of
/// fewer GPUs listed reaches its bound (the third retry, 10 s apart), whether it came at once or after a settle
/// time.
#[test]
fn an_enumeration_with_one_gpu_fewer_is_stored_as_a_change_after_the_bound() {
    let counts = |settles: Vec<(Duration, Duration)>| {
        let run = simulate_gpu_part(GpuScript {
            settles,
            reads: vec![Some(2), Some(1)],
            triggers: vec![Duration::from_secs(100)],
            end: Duration::from_secs(1_000),
        });
        run.sunk
            .iter()
            .map(|(at, s)| (at.as_millis(), s.get("gpu.count").map(str::to_owned)))
            .collect::<Vec<_>>()
    };
    let n = |at: u128, v: &str| (at, Some(v.to_owned()));
    assert_eq!(
        (
            counts(Vec::new()),
            counts(vec![(Duration::from_secs(100), Duration::from_secs(130))])
        ),
        (
            vec![
                n(0, "2"),
                n(102_000, "2"),
                n(112_000, "2"),
                n(122_000, "2"),
                n(132_000, "1")
            ],
            vec![
                n(0, "2"),
                n(102_000, "2"),
                n(130_050, "2"),
                n(140_050, "2"),
                n(150_050, "2"),
                n(160_050, "1")
            ]
        )
    );
}

/// Item 471, BC-3261: an adapter that leaves the D3DKMT list for a moment (a driver install: `gpu.count` 1, 0,
/// then 1 again 3 s later in the stored changes) records no change: the snapshot that lists no GPU carries the
/// GPU part read last, without `gpu.error`, and the next snapshot that lists the GPU ends the episode, whether it
/// is the retry 10 s later or the snapshot of the device change of its return.
#[test]
fn a_gpu_missing_for_a_moment_records_no_change() {
    let s = Duration::from_secs;
    let script = |triggers: Vec<Duration>| GpuScript {
        settles: Vec::new(),
        reads: vec![Some(1), Some(0), Some(1)],
        triggers,
        end: s(1_000),
    };
    let retried = simulate_gpu_part(script(vec![s(100)]));
    let returned = simulate_gpu_part(script(vec![s(100), s(103)]));
    let none = vec![Vec::<String>::new(); 2];
    assert_eq!(
        (
            sunk_summary(&retried),
            gpu_changes(&retried),
            sunk_summary(&returned),
            gpu_changes(&returned)
        ),
        (
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_000)
            ],
            none.clone(),
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 105_000)
            ],
            none
        )
    );
}

/// Item 471: one GPU of two missing for a moment records no change either.
#[test]
fn one_gpu_of_two_missing_for_a_moment_records_no_change() {
    let run = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: vec![Some(2), Some(1), Some(2)],
        triggers: vec![Duration::from_secs(100)],
        end: Duration::from_secs(1_000),
    });
    assert_eq!(
        (sunk_summary(&run), gpu_changes(&run)),
        (
            vec![
                gpus("2", "1", 0),
                gpus("2", "2", 102_000),
                gpus("2", "3", 112_000)
            ],
            vec![Vec::<String>::new(); 2]
        )
    );
}

/// Item 471: a GPU that stays missing is recorded as removed once, by the third retry (30 s after the first
/// snapshot that listed none), every `gpu.0.*` fact with it; the snapshots after it record nothing more, and the
/// hourly period resumes.
#[test]
fn a_gpu_missing_past_the_bound_is_recorded_once_after_it() {
    let s = Duration::from_secs;
    let run = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: vec![Some(1), Some(0)],
        triggers: vec![s(100)],
        end: s(4_000),
    });
    let mut removed: Vec<String> = run.sunk[0]
        .1
        .items()
        .iter()
        .filter(|i| i.key.starts_with("gpu."))
        .map(|i| match i.key.as_str() {
            "gpu.count" => "gpu.count: Some(\"1\") -> Some(\"0\")".to_owned(),
            key => format!("{key}: Some({:?}) -> None", i.value),
        })
        .collect();
    removed.sort();
    let mut changes = gpu_changes(&run);
    for c in &mut changes {
        c.sort();
    }
    let none = Vec::<String>::new();
    assert_eq!(
        (
            sunk_summary(&run),
            changes,
            removed.iter().any(|r| r.starts_with("gpu.0.name:"))
        ),
        (
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_000),
                gpus("1", "4", 122_000),
                gpus("0", "5", 132_000),
                gpus("0", "6", 3_732_000)
            ],
            vec![none.clone(), none.clone(), none.clone(), removed, none],
            true
        )
    );
}

/// Item 471: a failed enumeration during an episode of fewer GPUs listed carries the GPU part read last as well,
/// and neither ends the episode nor restarts its bound: the GPU listed again records nothing; still missing, it is
/// recorded at the third retry of the episode, as without the failure.
#[test]
fn a_failed_read_during_fewer_gpus_keeps_the_episode_and_its_bound() {
    let run = |last: usize| {
        simulate_gpu_part(GpuScript {
            settles: Vec::new(),
            reads: vec![Some(1), Some(0), None, Some(last)],
            triggers: vec![Duration::from_secs(100)],
            end: Duration::from_secs(1_000),
        })
    };
    let back = run(1);
    let gone = run(0);
    assert_eq!(
        (sunk_summary(&back), gpu_changes(&back), sunk_summary(&gone)),
        (
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_000),
                gpus("1", "4", 122_050)
            ],
            vec![Vec::<String>::new(); 3],
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_000),
                gpus("1", "4", 122_050),
                gpus("0", "5", 132_050)
            ]
        )
    );
}

/// Item 471, review R471-F4: a GPU that leaves the list (an external GPU unplugged) just before the enumerations
/// start failing is recorded as removed at the bound of the episode of fewer GPUs listed: the listing it saw
/// becomes the GPU part read last, so the snapshots carry it, and the stale marker of the failed reads that
/// follows is added to it, not to the part from before the removal.
#[test]
fn fewer_gpus_then_failed_reads_record_the_removal_at_the_bound() {
    let run = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: vec![Some(2), Some(1), None],
        triggers: vec![Duration::from_secs(100)],
        end: Duration::from_secs(1_000),
    });
    let stale = format!(
        "{GPU_STALE} 1970-01-01T00:01:40.000Z: {}; the GPU facts are those of that read",
        perfy_win::Error::Timeout { api: "test" }
    );
    assert_eq!(
        sunk_summary(&run),
        vec![
            gpus("2", "1", 0),
            gpus("2", "2", 102_000),
            gpus("2", "3", 112_000),
            gpus("2", "4", 122_050),
            gpus("1", "5", 132_100),
            (
                142_150,
                Some("1".to_owned()),
                Some(stale),
                Some("6".to_owned()),
                true
            )
        ]
    );
}

/// Item 471: an enumeration that lists fewer GPUs after a failed one ends the episode of failed reads and starts
/// one of fewer GPUs listed: the GPU part read last is carried without `gpu.error`, the GPU listed again records
/// nothing, and a GPU still missing is recorded at the third retry after that enumeration.
#[test]
fn fewer_gpus_after_a_failed_read_are_kept_without_the_error() {
    let run = |reads: Vec<Option<usize>>| {
        simulate_gpu_part(GpuScript {
            settles: Vec::new(),
            reads,
            triggers: vec![Duration::from_secs(100)],
            end: Duration::from_secs(1_000),
        })
    };
    let back = run(vec![Some(1), None, Some(0), Some(1)]);
    let gone = run(vec![Some(1), None, Some(0)]);
    assert_eq!(
        (sunk_summary(&back), gpu_changes(&back), sunk_summary(&gone)),
        (
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_050),
                gpus("1", "4", 122_050)
            ],
            vec![Vec::<String>::new(); 3],
            vec![
                gpus("1", "1", 0),
                gpus("1", "2", 102_000),
                gpus("1", "3", 112_050),
                gpus("1", "4", 122_050),
                gpus("1", "5", 132_050),
                gpus("0", "6", 142_050)
            ]
        )
    );
}

/// Item 471, BC-91: the snapshots of an episode of fewer GPUs listed stay bounded. Enumerations that alternate
/// between no GPU and a failure take six snapshots, the removal recorded at the fifth (the third retry, a failed
/// read that carries the listing the episode saw: R471-F4), then the hourly period resumes; device changes every
/// 5 s for 10 minutes take no snapshot beyond their own, and the removal is recorded at the bound of the episode
/// (60 s).
#[test]
fn the_snapshots_of_fewer_gpus_stay_bounded() {
    let s = Duration::from_secs;
    let mut alternating = vec![Some(1)];
    for _ in 0..50 {
        alternating.extend([Some(0), None]);
    }
    let alternating = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: alternating,
        triggers: vec![s(100)],
        end: s(7_300),
    });
    let storm: Vec<Duration> = (0..=120).map(|k| s(100 + 5 * k)).collect();
    let storm = simulate_gpu_part(GpuScript {
        settles: Vec::new(),
        reads: vec![Some(1), Some(0)],
        triggers: storm,
        end: s(1_000),
    });
    let first_without = storm
        .sunk
        .iter()
        .find(|(_, s)| s.get("gpu.count") == Some("0"))
        .map(|(at, _)| at.as_millis());
    assert_eq!(
        (
            alternating.taken,
            alternating
                .sunk
                .iter()
                .position(|(_, s)| s.get("gpu.count") == Some("0")),
            storm.taken.len(),
            first_without
        ),
        (
            vec![
                ms(0),
                s(102),
                s(112),
                ms(122_050),
                ms(132_050),
                ms(142_100),
                ms(3_742_100),
                ms(3_752_150)
            ],
            Some(4),
            122,
            Some(162_000)
        )
    );
}

/// Item 261, AGENTS.md §15: retries that panic count as retries, so they stop at the bound, and the snapshot held
/// back is then sunk with the error.
#[test]
fn retries_that_panic_stop_at_the_bound_and_the_held_snapshot_is_sunk() {
    let run = simulate_gpu_part_panicking(
        GpuScript {
            settles: vec![(Duration::ZERO, ms(1))],
            reads: vec![Some(1)],
            triggers: Vec::new(),
            end: Duration::from_secs(1_000),
        },
        1,
    );
    assert_eq!(
        (sunk_summary(&run), run.taken),
        (
            vec![(
                151,
                None,
                Some(GPU_NOT_READ.to_owned()),
                Some("1".to_owned()),
                true
            )],
            vec![ms(0), ms(51), ms(101), ms(151)]
        )
    );
}

/// Item 261: a stop while the first snapshot is held back sinks nothing: the store keeps the inventory it holds
/// rather than one without the GPU facts.
#[test]
fn a_stop_while_the_first_snapshot_is_held_back_sinks_nothing() {
    let run = simulate_gpu_part(GpuScript {
        settles: vec![(Duration::ZERO, Duration::from_secs(60))],
        reads: vec![Some(1)],
        triggers: Vec::new(),
        end: Duration::from_secs(30),
    });
    assert_eq!((run.sunk.len(), run.taken), (0, vec![ms(0)]));
}

// --- review R430: adapters placed by their device (F01, F02) -------------------------------------------------

/// One interface-table row: `n` is the GUID's last digit; `hardware` is the driver's `HardwareInterface` flag.
fn described_row(n: u8, hardware: bool, description: &str) -> perfy_win::net::Described {
    perfy_win::net::Described {
        interface: perfy_win::net::Interface {
            luid: u64::from(n),
            index: u32::from(n),
            guid: u128::from(n),
            if_type: 6,
            hardware,
            oper_status: 1,
            media_connect_state: 1,
            physical_medium: 14,
            transmit_link_speed: 0,
            receive_link_speed: 0,
            in_octets: 0,
            out_octets: 0,
            in_errors: 0,
            out_errors: 0,
            in_discards: 0,
            out_discards: 0,
        },
        alias: format!("Adapter {n}"),
        description: description.to_owned(),
        filter: false,
    }
}

/// The GUID text of `described_row(n, ..)`.
fn guid_of(n: u8) -> String {
    crate::providers::net::guid_text(u128::from(n))
}

/// A registry of network adapters: for each `(n, instance id, driver key number, NetCfgInstanceId of the driver
/// key)` the connection key, the device's `Driver` value and the driver key's `NetCfgInstanceId`.
struct Adapters(Vec<(u8, String, String, String)>);

fn adapters(list: Vec<(u8, &str, &str, String)>) -> Adapters {
    Adapters(
        list.into_iter()
            .map(|(n, i, d, c)| (n, i.to_owned(), d.to_owned(), c))
            .collect(),
    )
}

impl Adapters {
    fn read(&self, key: &str, value: &str) -> Result<Option<Vec<String>>, perfy_win::Error> {
        let class = r"{4d36e972-e325-11ce-bfc1-08002be10318}";
        for (n, instance, driver, cfg) in &self.0 {
            let connection = format!(
                r"SYSTEM\CurrentControlSet\Control\Network\{class}\{{{}}}\Connection",
                guid_of(*n)
            );
            let found = if key.eq_ignore_ascii_case(&connection) && value == "PnPInstanceId" {
                Some((*instance).to_owned())
            } else if key == format!(r"SYSTEM\CurrentControlSet\Enum\{instance}")
                && value == "Driver"
            {
                Some(format!(r"{class}\{driver}"))
            } else if key == format!(r"SYSTEM\CurrentControlSet\Control\Class\{class}\{driver}")
                && value == "NetCfgInstanceId"
            {
                Some(cfg.clone())
            } else {
                None
            };
            if let Some(v) = found {
                return Ok(Some(vec![v]));
            }
        }
        Ok(None)
    }
}

fn cfg_of(n: u8) -> String {
    format!("{{{}}}", guid_of(n).to_ascii_uppercase())
}

/// R430-F01: the driver's own `HardwareInterface` flag is not enough to name an adapter: a virtual adapter whose
/// driver sets it (a VPN, a hypervisor), on a `ROOT` or `SWD` device, is listed without its description; one on the
/// PCI or USB bus is named. A device that cannot be placed is not named either.
#[test]
fn a_description_needs_a_hardware_bus_besides_the_drivers_flag() {
    let rows = [
        described_row(1, true, "Example PCIe Ethernet Controller"),
        described_row(2, true, "Example USB Ethernet Adapter"),
        described_row(3, true, "ExampleVPN Virtual Adapter"),
        described_row(4, true, "Example Virtual Switch Adapter"),
        described_row(5, true, "Example Adapter Without Key"),
        described_row(6, false, "ExampleVPN Tunnel"),
    ];
    let registry = adapters(vec![
        (1, r"PCI\VEN_FFFF&DEV_0001\4&0&0&00E4", "0001", cfg_of(1)),
        (2, r"USB\VID_FFFF&PID_0001\SERIAL0001", "0002", cfg_of(2)),
        (3, r"ROOT\NET\0000", "0003", cfg_of(3)),
        (4, r"SWD\EXAMPLE\0000", "0004", cfg_of(4)),
        (6, r"ROOT\NET\0001", "0006", cfg_of(6)),
    ]);
    let (kept, virtuals) = net_list(&rows, &|k, v| registry.read(k, v));
    let by_alias = |alias: &str| kept.iter().find(|n| n.alias == alias).unwrap();
    assert!(by_alias("Adapter 1").physical);
    assert!(by_alias("Adapter 2").physical);
    for alias in ["Adapter 3", "Adapter 4", "Adapter 5"] {
        assert!(!by_alias(alias).physical, "{alias}");
    }
    assert_eq!(kept.len(), 5, "the row without the flag is not listed");
    assert_eq!(virtuals, 1);
    let mut facts = Facts::default();
    net_items(&mut facts, &kept);
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    let described: Vec<&str> = s
        .items()
        .iter()
        .filter(|i| i.key.ends_with(".description"))
        .map(|i| i.value.as_str())
        .collect();
    assert_eq!(
        described,
        [
            "Example PCIe Ethernet Controller",
            "Example USB Ethernet Adapter"
        ]
    );
    assert!(
        !s.items().iter().any(|i| i.value.contains("ExampleVPN")
            || i.value.contains("Virtual Switch")
            || i.value.contains("SERIAL")),
        "no virtual adapter's text and no instance id in the facts"
    );
}

/// R430-F02: the extra ports of one Wi-Fi card (GUIDs of their own, the card's driver key, whose `NetCfgInstanceId`
/// is the primary port's) are not listed: one adapter per device.
#[test]
fn the_ports_of_one_card_are_one_adapter() {
    let rows = [
        described_row(1, true, "Example Wi-Fi Card"),
        described_row(2, true, "Example Wi-Fi Card #2"),
        described_row(3, true, "Example Wi-Fi Card #3"),
        described_row(4, true, "Example Ethernet Controller"),
    ];
    let card = r"PCI\VEN_FFFF&DEV_0002\4&0&0&00E0";
    let registry = adapters(vec![
        (1, card, "0011", cfg_of(1)),
        (2, card, "0011", cfg_of(1)),
        (3, card, "0011", cfg_of(1)),
        (4, r"PCI\VEN_FFFF&DEV_0003\4&0&0&00E4", "0002", cfg_of(4)),
    ]);
    let (kept, _) = net_list(&rows, &|k, v| registry.read(k, v));
    let aliases: Vec<&str> = kept.iter().map(|n| n.alias.as_str()).collect();
    assert_eq!(aliases, ["Adapter 1", "Adapter 4"]);
    assert!(kept.iter().all(|n| n.physical));
    let mut facts = Facts::default();
    net_items(&mut facts, &kept);
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("net.count"), Some("2"));
    assert_eq!(s.get("net.0.description"), Some("Example Wi-Fi Card"));
}

/// R430-F02 and AGENTS.md section 15: when the driver key cannot be read (no `Driver` value, no `NetCfgInstanceId`),
/// the adapter stays listed, never dropped.
#[test]
fn an_adapter_whose_driver_key_cannot_be_read_stays_listed() {
    let rows = [described_row(1, true, "Example PCIe Ethernet Controller")];
    let device_only = |k: &str, v: &str| -> Result<Option<Vec<String>>, perfy_win::Error> {
        if k.ends_with(r"\Connection") && v == "PnPInstanceId" {
            Ok(Some(vec![r"PCI\VEN_FFFF&DEV_0001\4&0&0&00E4".to_owned()]))
        } else {
            Err(perfy_win::Error::win32("RegGetValueW", 5))
        }
    };
    let (kept, _) = net_list(&rows, &device_only);
    assert_eq!(kept.len(), 1);
    assert!(kept[0].physical, "its bus is known, its port number is not");
    let nothing = |_: &str, _: &str| -> Result<Option<Vec<String>>, perfy_win::Error> {
        Err(perfy_win::Error::win32("RegGetValueW", 5))
    };
    let (kept, virtuals) = net_list(&rows, &nothing);
    assert_eq!((kept.len(), kept[0].physical, virtuals), (1, false, 0));
}

/// The device of an interface: the enumerator in upper case, and whether the interface is the device's primary port.
/// A malformed instance id gives nothing, and the instance id is never kept.
#[test]
fn the_device_of_an_interface_is_its_enumerator_and_its_port() {
    let guid = guid_of(1);
    let long_name = "P".repeat(300);
    let device = |instance: &str, cfg: &str| {
        let registry = adapters(vec![(1, instance, "0001", cfg.to_owned())]);
        net_device(&|k, v| registry.read(k, v), &guid)
    };
    assert_eq!(
        device(r"pci\VEN_FFFF&DEV_0001\4&0&0&00E4", &cfg_of(1)),
        NetDevice {
            enumerator: Some("PCI".to_owned()),
            primary: Some(true)
        }
    );
    assert_eq!(
        device(r"USB\VID_FFFF&PID_0001\X", &cfg_of(2)).primary,
        Some(false)
    );
    for bad in [
        "",
        r"\PCI\X",
        r"PCI\\X",
        "PCI\u{7}\\X",
        r"A\..\..\SAM",
        long_name.as_str(),
    ] {
        let d = device(bad, &cfg_of(1));
        assert!(
            d.enumerator.as_deref().is_none_or(|e| e.len() <= 16),
            "{bad:?}: {d:?}"
        );
        assert_ne!(d.enumerator.as_deref(), Some(bad), "{bad:?}");
    }
    let long = format!("{}\\X", "E".repeat(40));
    assert_eq!(device(&long, &cfg_of(1)).enumerator, None);
}
