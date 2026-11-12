#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use crate::inventory::tests::machine_profile;
use crate::inventory::{FILE_WAIT, FileRead, WSLCONFIG_READS, read_with_wait};
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use std::sync::{Arc, Mutex};

/// `BATTERY_INFORMATION` capability bits (poclass.h).
const SYSTEM_BATTERY: u32 = 0x8000_0000;
const CAPACITY_RELATIVE: u32 = 0x4000_0000;
const IS_SHORT_TERM: u32 = 0x2000_0000;

fn info(capabilities: u32, chemistry: &[u8; 4], designed: u32) -> Info {
    Info {
        capabilities,
        technology: 1,
        chemistry: *chemistry,
        designed,
        full: designed,
        cycles: 7,
    }
}

fn read(info: Info, name: Option<&str>, maker: Option<&str>) -> Slot {
    Ok(Some(BatteryRead {
        info: Ok(info),
        name: name.map(str::to_owned),
        maker: maker.map(str::to_owned),
    }))
}

fn snapshot(f: Facts) -> Snapshot {
    f.into_snapshot(Timestamp::from_secs(0))
}

fn items(read: &Result<Vec<Slot>, String>) -> Snapshot {
    let mut f = Facts::default();
    battery_items(&mut f, read, None);
    snapshot(f)
}

/// This desktop: no battery interface, `battery.count` 0 and nothing else.
#[test]
fn a_desktop_has_zero_batteries_and_no_other_battery_fact() {
    let s = items(&Ok(Vec::new()));
    assert_eq!(s.get("battery.count"), Some("0"));
    assert_eq!(s.items().len(), 1);
}

/// One laptop battery: its name, maker, chemistry, kind, units and design capacity in Wh.
#[test]
fn a_laptop_battery_gives_its_static_facts() {
    let s = items(&Ok(vec![
        Ok(None),
        read(
            info(SYSTEM_BATTERY, b"LION", 56_000),
            Some("  DELL 7FHHV  "),
            Some("SMP"),
        ),
    ]));
    let get = |k: &str| s.get(k);
    assert_eq!(get("battery.count"), Some("1"));
    assert_eq!(get("battery.0.name"), Some("DELL 7FHHV"));
    assert_eq!(get("battery.0.maker"), Some("SMP"));
    assert_eq!(get("battery.0.chemistry"), Some("LION"));
    assert_eq!(get("battery.0.kind"), Some("system"));
    assert_eq!(get("battery.0.units"), Some("mWh"));
    assert_eq!(get("battery.0.design"), Some("56.0 Wh"));
    assert_eq!(get("battery.error"), None);
}

/// A UPS, a battery in relative units, a peripheral battery that is not a system battery (not counted), names that
/// are blank or missing (no fact), an unknown design capacity (no fact).
#[test]
fn kinds_units_and_missing_values() {
    let s = items(&Ok(vec![
        read(
            info(SYSTEM_BATTERY | IS_SHORT_TERM, b"PbAc", 90_000),
            Some("Back-UPS"),
            None,
        ),
        read(
            info(SYSTEM_BATTERY | CAPACITY_RELATIVE, b"LiP ", 100),
            Some("   "),
            Some(""),
        ),
        read(info(0, b"NiMH", 2_000), Some("mouse"), None),
        read(info(SYSTEM_BATTERY, b"\0\0\0\0", u32::MAX), None, None),
    ]));
    let get = |k: &str| s.get(k);
    assert_eq!(get("battery.count"), Some("3"));
    assert_eq!(
        (
            get("battery.0.kind"),
            get("battery.0.units"),
            get("battery.0.design")
        ),
        (Some("ups"), Some("mWh"), Some("90.0 Wh"))
    );
    assert_eq!(
        (
            get("battery.1.units"),
            get("battery.1.design"),
            get("battery.1.chemistry")
        ),
        (Some("relative"), Some("100"), Some("LiP"))
    );
    assert_eq!(
        (get("battery.1.name"), get("battery.1.maker")),
        (None, None)
    );
    assert_eq!(
        (
            get("battery.2.design"),
            get("battery.2.chemistry"),
            get("battery.2.name")
        ),
        (None, None, None)
    );
    assert!(s.items().iter().all(|i| !i.value.contains("mouse")));
}

/// AGENTS.md section 8 and 15: a driver's strings are escaped and bounded (control and bidirectional characters, 1
/// KiB of text); no other battery string exists in the facts.
#[test]
fn battery_names_are_escaped_and_bounded() {
    let long = "A".repeat(1024);
    let s = items(&Ok(vec![read(
        info(SYSTEM_BATTERY, b"LION", 50_000),
        Some("Bat\u{202e}tery\u{7}"),
        Some(&long),
    )]));
    let name = s.get("battery.0.name").unwrap();
    assert!(
        !name.contains('\u{202e}') && !name.contains('\u{7}'),
        "{name:?}"
    );
    assert!(s.get("battery.0.maker").unwrap().len() <= NAME_BYTES);
}

/// Item 225: `battery.source` only while the power manager reports a battery: `driver` when a battery's
/// information was read, `power manager` when the listing failed or only refusals came back; none on a desktop or
/// when the presence is not known.
#[test]
fn the_source_of_the_battery_information_is_named_while_a_battery_is_present() {
    let laptop = Ok(vec![read(
        info(SYSTEM_BATTERY, b"LION", 50_000),
        None,
        None,
    )]);
    let refused = Ok(vec![Ok(Some(BatteryRead {
        info: Err("DeviceIoControl failed: win32 0x00000001".to_owned()),
        name: None,
        maker: None,
    }))]);
    let unlisted = Err("battery interfaces: failed".to_owned());
    let source = |read: &Result<Vec<Slot>, String>, present: Option<bool>| {
        let mut f = Facts::default();
        battery_items(&mut f, read, present);
        snapshot(f).get("battery.source").map(str::to_owned)
    };
    let text = |t: &str| Some(t.to_owned());
    assert_eq!(
        [
            source(&laptop, Some(true)),
            source(&refused, Some(true)),
            source(&unlisted, Some(true)),
            source(&laptop, Some(false)),
            source(&laptop, None),
        ],
        [
            text("driver"),
            text("power manager"),
            text("power manager"),
            None,
            None
        ]
    );
}

/// The listing that fails, an interface that cannot be read (named, with the count of the others), and the
/// batteries next to it kept.
#[test]
fn read_errors_are_named_and_the_other_batteries_kept() {
    let s = items(&Err(
        "battery interfaces: CM_Get_Device_Interface_List failed".to_owned(),
    ));
    assert!(
        s.get("battery.error")
            .unwrap()
            .starts_with("battery interfaces")
    );
    assert_eq!(s.get("battery.count"), None, "nothing known: no count");
    let s = items(&Ok(vec![
        Err("CreateFileW: access denied".to_owned()),
        read(info(SYSTEM_BATTERY, b"LION", 40_000), Some("B"), None),
        Err("IOCTL_BATTERY_QUERY_INFORMATION: error 433".to_owned()),
    ]));
    assert_eq!(s.get("battery.count"), Some("1"));
    assert_eq!(
        s.get("battery.error"),
        Some("CreateFileW: access denied (and 1 more)")
    );
}

/// N4-W2C-04 regression test (BC-2702): when no system battery could be read and an interface could not be read
/// (every open refused, or the one refused next to a peripheral battery), the count is not known: no
/// `battery.count`, which a desktop's "0" would claim, and `battery.error` names the failures.
#[test]
fn no_count_is_written_when_no_system_battery_could_be_read() {
    let refused = || Err("CreateFileW failed: win32 0x00000005".to_owned());
    let every_open_refused = items(&Ok(vec![refused(), refused()]));
    let beside_a_peripheral = items(&Ok(vec![
        refused(),
        read(info(0, b"NiMH", 2_000), Some("mouse"), None),
    ]));
    assert_eq!(
        [&every_open_refused, &beside_a_peripheral].map(|s| (
            s.get("battery.count"),
            s.get("battery.error").map(str::to_owned)
        )),
        [
            (
                None,
                Some("CreateFileW failed: win32 0x00000005 (and 1 more)".to_owned())
            ),
            (
                None,
                Some("CreateFileW failed: win32 0x00000005".to_owned())
            )
        ]
    );
}

/// W2CR-F05 regression test (BC-2702): a listing of more interfaces than are read (UPSes and peripherals listed
/// before the system battery) is an incomplete read: with only empty slots read, no `battery.count` = 0 is written
/// and `battery.error` names the truncation; a system battery among the interfaces read is still counted, and a
/// listing of exactly [`MAX_BATTERIES`] is a complete read.
#[test]
fn a_listing_longer_than_the_interfaces_read_is_an_incomplete_read() {
    let listed = [(); MAX_BATTERIES + 1];
    let over = |n| Err(truncated(n));
    let empty = items(&Ok(crate::providers::battery::read_listed(
        &listed,
        |_| Ok(None),
        over,
    )));
    let mut first = true;
    let with_system = items(&Ok(crate::providers::battery::read_listed(
        &listed,
        |_| {
            if std::mem::take(&mut first) {
                read(info(SYSTEM_BATTERY, b"LION", 50_000), Some("Main"), None)
            } else {
                Ok(None)
            }
        },
        over,
    )));
    let exact = items(&Ok(crate::providers::battery::read_listed(
        &[(); MAX_BATTERIES],
        |_| Ok(None),
        over,
    )));
    let facts = |s: &Snapshot| {
        (
            s.get("battery.count").map(str::to_owned),
            s.get("battery.error").map(str::to_owned),
        )
    };
    assert_eq!(
        [facts(&empty), facts(&with_system), facts(&exact)],
        [
            (None, Some(truncated(MAX_BATTERIES + 1))),
            (Some("1".to_owned()), Some(truncated(MAX_BATTERIES + 1))),
            (Some("0".to_owned()), None)
        ]
    );
    assert_eq!(
        truncated(9),
        "9 battery interfaces listed, the first 8 read"
    );
}

// The bounded-read tests below share the process-wide places of `BATTERY_READS` (and of the file reads): each
// assumes a process of its own, as nextest runs every test (the gate V1 and the hw profile). Under libtest's threads
// in one process they would race, a stuck read of one holding the place another expects free (W2CR-F04).

/// AGENTS.md section 15: a battery read that blocks (a stuck UPS driver) is given up after the wait: the snapshot
/// gets `battery.error` = `timed out` and completes; with a battery the power manager reports, the facts say it
/// alone answers (item 225).
#[test]
fn a_battery_read_that_blocks_times_out_and_the_snapshot_completes() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let start = std::time::Instant::now();
    let mut f = Facts::default();
    batteries_with(&mut f, Duration::from_millis(200), Some(true), move || {
        let _ = blocked.recv();
        Ok(Vec::new())
    });
    f.put("after", "yes");
    let s = snapshot(f);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(s.get("battery.error"), Some("timed out"));
    assert_eq!(s.get("battery.source"), Some("power manager"));
    assert_eq!(s.get("after"), Some("yes"));
    drop(release);
}

/// N4-W2C-02 regression test (BC-2701): a battery read that never returns (a stuck battery or UPS driver) holds the
/// battery reads' one place only. The next snapshots start no battery read and say why, the inventory's file reads
/// (the X3D driver version, the OEM tools, `.wslconfig`) still run, and a battery read runs again once the stuck
/// one ends.
#[test]
fn a_stuck_battery_read_holds_only_the_battery_place() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let blocked = Arc::new(Mutex::new(blocked));
    let errors: Vec<Option<String>> = (0..3)
        .map(|_| {
            let blocked = Arc::clone(&blocked);
            let mut f = Facts::default();
            batteries_with(&mut f, Duration::from_millis(50), None, move || {
                let _ = blocked.lock().map(|rx| rx.recv());
                Ok(Vec::new())
            });
            snapshot(f).get("battery.error").map(str::to_owned)
        })
        .collect();
    let file = read_with_wait(&WSLCONFIG_READS, FILE_WAIT, || FileRead::Absent);
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while BATTERY_READS.waiting() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut f = Facts::default();
    batteries_with(&mut f, BATTERY_WAIT, None, || Ok(Vec::new()));
    let again = snapshot(f).get("battery.count").map(str::to_owned);
    let text = |t: &str| Some(t.to_owned());
    assert_eq!(
        (errors, file, again),
        (
            vec![text("timed out"), text(STILL_WAITING), text(STILL_WAITING)],
            FileRead::Absent,
            text("0")
        )
    );
}

#[test]
fn the_lid_and_modern_standby_come_from_the_power_capabilities() {
    let caps = |lid: bool, modern_standby: bool| Capabilities {
        lid,
        s3: !modern_standby,
        modern_standby,
        batteries_present: lid,
        short_term: false,
        ups_present: false,
    };
    let mut f = Facts::default();
    capability_items(&mut f, &Ok(caps(false, false)));
    let s = snapshot(f);
    assert_eq!(
        (s.get("system.lid"), s.get("sleep.modern_standby")),
        (Some("no"), Some("no"))
    );
    let mut f = Facts::default();
    capability_items(&mut f, &Ok(caps(true, true)));
    let s = snapshot(f);
    assert_eq!(
        (s.get("system.lid"), s.get("sleep.modern_standby")),
        (Some("yes"), Some("yes"))
    );
    let mut f = Facts::default();
    capability_items(
        &mut f,
        &Err(perfy_win::Error::Malformed {
            api: "CallNtPowerInformation(SystemPowerCapabilities)",
            what: "a BOOLEAN byte other than 0 or 1",
        }),
    );
    let s = snapshot(f);
    assert!(s.get("sleep.error").unwrap().contains("BOOLEAN"));
    assert_eq!(
        (s.get("system.lid"), s.get("sleep.modern_standby")),
        (None, None)
    );
}

/// Valid on any Windows 11 PC: the battery facts and the capabilities read without privileges and within the wait.
#[test]
fn os_the_battery_and_sleep_facts_read_without_privileges() {
    let mut f = Facts::default();
    batteries(&mut f);
    power_capabilities(&mut f);
    let s = snapshot(f);
    assert!(
        s.get("battery.count").is_some(),
        "{:?}",
        s.get("battery.error")
    );
    assert!(matches!(s.get("sleep.modern_standby"), Some("yes" | "no")));
    assert!(matches!(s.get("system.lid"), Some("yes" | "no")));
}

/// This desktop: its battery, lid, Modern Standby and chassis facts are the machine profile's `[power]` (no system
/// battery, no lid, no Modern Standby, a desktop chassis).
#[test]
fn hw_this_desktops_battery_sleep_and_chassis_facts_are_the_profiles() {
    let profile = machine_profile::this_machine();
    let power = profile
        .tables("power")
        .next()
        .expect("[power] in the profile");
    let mut f = Facts::default();
    batteries(&mut f);
    power_capabilities(&mut f);
    crate::inventory::platform::smbios(&mut f);
    let s = snapshot(f);
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    assert_eq!(
        s.get("battery.count").map(|c| c != "0"),
        Some(power.flag("system_battery", false))
    );
    assert_eq!(s.get("system.lid"), Some(yes_no(power.flag("lid", false))));
    assert_eq!(
        s.get("sleep.modern_standby"),
        Some(yes_no(power.flag("modern_standby", false)))
    );
    assert_eq!(s.get("system.chassis"), power.get("chassis"));
}
