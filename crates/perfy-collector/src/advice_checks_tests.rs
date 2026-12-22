//! Item 410: the inputs of D16 (drive health), D18 (power settings) and D19 (wired link speed) read from real stores,
//! and the items they give through `evaluate`; absent, implausible and out-of-window readings never fire an item.
//! Item 419: D19's kinds and highest speeds from the inventory, and D17's free space (`disk.free`), with a store from
//! before that series.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
// The writer commits without a flush: the tests check what the store holds, not its durability (BC-3334).
use crate::analytics::tests::no_flush;
use perfy_analyze::advice::{Check, RuleId, State};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::metrics;
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

/// 2026-10-01T00:00:00Z.
const DAY0: i64 = 1_790_812_800;
const DAY_S: i64 = 86_400;
/// The evaluation: 40 days after DAY0, at noon.
const NOW: i64 = DAY0 + 40 * DAY_S + 12 * 3600;
const SLOW: GroupId = GroupId(6);
const FAST: GroupId = GroupId(1);
const HDD: &str = "Fixture HDD 6TB";
const SSD: &str = "Fixture NVMe 2TB";

struct Store {
    w: Writer,
}

impl Store {
    fn new(dir: &TestDir) -> Store {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        w.register_group(FAST, "1s", 1_000_000).expect("group");
        w.register_group(SLOW, "10min", 600_000_000).expect("group");
        Store { w }
    }

    fn series(
        &mut self,
        metric: &str,
        entity: EntityKey,
        source: &str,
        group: GroupId,
    ) -> SeriesId {
        self.w
            .register_series(
                &metrics::desc(metric, entity, source).expect("desc"),
                group,
                Timestamp::from_secs(DAY0),
            )
            .expect("series")
    }

    /// One frame of `group` at `secs`: the writer drops a frame whose tick is not after the group's last one, so each
    /// test writes a group's frames in time order, one frame per tick.
    fn put(&mut self, group: GroupId, secs: i64, samples: &[(SeriesId, f64, SampleFlags)]) {
        let kept = self
            .w
            .accept(&GroupFrame {
                group,
                tick: Timestamp::from_secs(secs),
                samples: samples
                    .iter()
                    .map(|(id, value, flags)| {
                        (
                            *id,
                            Sample {
                                value: Some(*value),
                                flags: *flags,
                            },
                        )
                    })
                    .collect(),
            })
            .expect("sample");
        assert!(kept, "a frame in time order");
    }

    fn view(mut self, dir: &TestDir) -> StoreView {
        self.w.stage().expect("stage");
        drop(self.w);
        StoreView::open(&dir.join("perfy.db")).expect("view")
    }
}

fn hdd() -> EntityKey {
    EntityKey::disk(HDD, "SN-PLACEHOLDER-1").expect("key")
}

fn ssd() -> EntityKey {
    EntityKey::disk(SSD, "SN-PLACEHOLDER-2").expect("key")
}

/// D16: SMART 5 read 8 before the 30-day window, rose twice inside it (to 12, then 16, with a transient 0 between that
/// is no rise), and the NVMe drive's states: the counts span every kept reading, the rises are the window's, and the
/// latest states are taken; the drive is named by its model only.
#[test]
fn drive_health_counts_the_rises_of_the_window_and_takes_the_latest_states() {
    let dir = TestDir::new("advice-410-health");
    let mut s = Store::new(&dir);
    let realloc = s.series("disk.reallocated", hdd(), "ata", SLOW);
    let warning = s.series("disk.critical_warning", ssd(), "nvme", SLOW);
    let spare = s.series("disk.spare", ssd(), "nvme", SLOW);
    let wear = s.series("disk.wear", ssd(), "nvme", SLOW);
    let none = SampleFlags::NONE;
    for (day, v) in [
        (0, 8.0),
        (5, 8.0),
        (25, 12.0),
        (30, 0.0),
        (31, 12.0),
        (35, 16.0),
    ] {
        s.put(SLOW, DAY0 + day * DAY_S, &[(realloc, v, none)]);
    }
    s.put(SLOW, NOW - 7200, &[(wear, 0.41, none)]);
    // An implausible newest wear reading is not used: the previous usable one is.
    s.put(
        SLOW,
        NOW - 3600,
        &[
            (warning, 1.0, none),
            (spare, 0.05, none),
            (wear, 9.0, SampleFlags::IMPLAUSIBLE),
        ],
    );
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let now = Timestamp::from_secs(NOW);
    let mut drives = drive_health(&view, &entries, now).expect("read").0;
    drives.sort_by(|a, b| a.model.cmp(&b.model));
    let [hdd, ssd] = drives.as_slice() else {
        panic!("two drives: {drives:?}");
    };
    let c = hdd.reallocated.expect("SMART 5");
    assert_eq!((hdd.model.as_str(), hdd.protocol), (HDD, DiskProtocol::Ata));
    assert_eq!((c.first, c.last, c.rises), (8, 16, 2), "{c:?}");
    assert_eq!(c.first_at, Timestamp::from_secs(DAY0));
    assert_eq!(
        c.last_rise_at,
        Some(Timestamp::from_secs(DAY0 + 35 * DAY_S))
    );
    assert_eq!(ssd.protocol, DiskProtocol::Nvme);
    let near = |r: Option<HealthReading>, v: f64| r.is_some_and(|r| (r.value - v).abs() < 1e-9);
    assert!(near(ssd.critical_warning, 1.0), "{ssd:?}");
    assert!(near(ssd.spare, 0.05), "{ssd:?}");
    assert!(near(ssd.wear, 0.41), "{ssd:?}");
    assert_eq!(
        ssd.wear.map(|r| r.at),
        Some(Timestamp::from_secs(NOW - 7200))
    );
    let e = evaluate(&view, now).expect("evaluate");
    let d16 = e.day0.item(RuleId::D16, Check::DayZero).expect("D16");
    assert_eq!(d16.state, State::Advised, "{}", d16.summary);
    assert!(!format!("{d16:?}").contains("SN-PLACEHOLDER"));
    assert!(
        e.inputs.contains(
            "  Drive health over the last 30 days: 2 drives with readings; Power settings"
        ),
        "{}",
        e.inputs
    );
}

/// D16: readings older than the window give no count and no state, and a store without health series gives no drive.
#[test]
fn drive_health_leaves_out_readings_older_than_the_window() {
    let dir = TestDir::new("advice-410-health-old");
    let mut s = Store::new(&dir);
    let realloc = s.series("disk.reallocated", hdd(), "ata", SLOW);
    let warning = s.series("disk.critical_warning", ssd(), "nvme", SLOW);
    s.put(
        SLOW,
        DAY0,
        &[
            (realloc, 8.0, SampleFlags::NONE),
            (warning, 4.0, SampleFlags::NONE),
        ],
    );
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let drives = drive_health(&view, &entries, Timestamp::from_secs(NOW))
        .expect("read")
        .0;
    assert!(
        drives
            .iter()
            .all(|d| d.reallocated.is_none() && d.critical_warning.is_none()),
        "{drives:?}"
    );
    let empty = TestDir::new("advice-410-health-none");
    let view = Store::new(&empty).view(&empty);
    let entries = view.series().expect("catalogue");
    assert!(
        drive_health(&view, &entries, Timestamp::from_secs(NOW))
            .expect("read")
            .0
            .is_empty()
    );
    let e = evaluate(&view, Timestamp::from_secs(NOW)).expect("evaluate");
    for rule in [RuleId::D16, RuleId::D18, RuleId::D19] {
        let item = e.day0.item(rule, Check::DayZero).expect("item");
        assert!(!item.state.fires(), "{rule:?}: {}", item.summary);
    }
}

/// D18: the newest Energy saver reading, and the newest power mode a game in Game Mode does not hide (code 5 is
/// skipped); a PC without a `power.ac` series has no battery. Energy saver on then gives the advice through `evaluate`.
#[test]
fn power_state_takes_the_newest_mode_a_game_does_not_hide() {
    let dir = TestDir::new("advice-410-power");
    let mut s = Store::new(&dir);
    let saver = s.series("power.saver", EntityKey::system(), "power", FAST);
    let mode = s.series("power.effective_mode", EntityKey::system(), "power", FAST);
    let none = SampleFlags::NONE;
    s.put(FAST, NOW - 2 * 3600, &[(mode, 1.0, none)]);
    s.put(FAST, NOW - 60, &[(saver, 1.0, none), (mode, 5.0, none)]);
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let now = Timestamp::from_secs(NOW);
    let p = power_state(&view, &entries, now)
        .expect("read")
        .0
        .expect("power series");
    assert_eq!(p.saver.map(|r| r.value), Some(1.0));
    assert_eq!(
        p.mode.map(|r| (r.at, r.value)),
        Some((Timestamp::from_secs(NOW - 2 * 3600), 1.0))
    );
    assert!(!p.battery && p.ac.is_none());
    let e = evaluate(&view, now).expect("evaluate");
    let d18 = e.day0.item(RuleId::D18, Check::DayZero).expect("D18");
    assert_eq!(d18.state, State::Advised, "{}", d18.summary);
}

/// D19: the interface with a Wi-Fi signal series is left out; the other's link speed is passed in bit/s (stored in B/s),
/// and a link speed older than 24 h is not.
#[test]
fn wired_links_leave_out_wi_fi_and_old_readings() {
    let dir = TestDir::new("advice-410-links");
    let mut s = Store::new(&dir);
    let wired = EntityKey::net("{00000000-0000-0000-0000-00000000000a}").expect("key");
    let wifi = EntityKey::net("{00000000-0000-0000-0000-00000000000b}").expect("key");
    let old = EntityKey::net("{00000000-0000-0000-0000-00000000000c}").expect("key");
    let wired_rx = s.series("net.link.rx", wired, "iphlp", FAST);
    let wifi_rx = s.series("net.link.rx", wifi.clone(), "iphlp", FAST);
    let rssi = s.series("net.wifi.rssi", wifi, "wlan", FAST);
    let old_rx = s.series("net.link.rx", old, "iphlp", FAST);
    let none = SampleFlags::NONE;
    s.put(FAST, NOW - 3 * DAY_S, &[(old_rx, 12_500_000.0, none)]);
    s.put(
        FAST,
        NOW - 30,
        &[
            (wired_rx, 12_500_000.0, none),
            (wifi_rx, 150_000_000.0, none),
            (rssi, -60.0, none),
        ],
    );
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let now = Timestamp::from_secs(NOW);
    let links = wired_links(&view, &entries, None, now).expect("read").0;
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].bits, 100e6);
    assert_eq!((links[0].max_bits, links[0].ethernet), (None, None));
    let e = evaluate(&view, now).expect("evaluate");
    let d19 = e.day0.item(RuleId::D19, Check::DayZero).expect("D19");
    assert_eq!(
        d19.state,
        State::Ok,
        "information: the adapter's highest speed is not recorded"
    );
    assert!(
        d19.summary.contains("linked at 100 Mbit/s"),
        "{}",
        d19.summary
    );
}

// --- item 419: D19 with the inventory's kinds and speeds, D17 with the free space ----------------------------------

/// The inventory snapshot `items` stored at `secs`.
fn record_inventory(s: &mut Store, secs: i64, items: &[(&str, &str)]) {
    let items: Vec<perfy_model::inventory::Item> = items
        .iter()
        .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
        .collect();
    s.w.record_inventory(
        &perfy_model::inventory::Snapshot::new(Timestamp::from_secs(secs), items)
            .expect("snapshot"),
    )
    .expect("inventory");
}

/// Item 419: the kind and the highest speed of each link come from the inventory, joined by the interface's entity;
/// an interface the inventory names Wi-Fi is left out even without a signal series; a Gigabit adapter linked at
/// 100 Mbit/s is then advised through `evaluate`, and the inventory's values are never read for another interface.
#[test]
fn wired_links_take_the_kind_and_the_highest_speed_from_the_inventory() {
    let dir = TestDir::new("advice-419-links");
    let mut s = Store::new(&dir);
    let wired = EntityKey::net("{00000000-0000-0000-0000-00000000000a}").expect("key");
    let wifi = EntityKey::net("{00000000-0000-0000-0000-00000000000b}").expect("key");
    let unlisted = EntityKey::net("{00000000-0000-0000-0000-00000000000d}").expect("key");
    record_inventory(
        &mut s,
        NOW - 3600,
        &[
            ("net.count", "2"),
            ("net.0.entity", wired.as_str()),
            ("net.0.kind", "wired"),
            ("net.0.speed_max", "2500 Mbit/s"),
            ("net.1.entity", wifi.as_str()),
            ("net.1.kind", "wifi"),
        ],
    );
    let wired_rx = s.series("net.link.rx", wired, "iphlp", FAST);
    let wifi_rx = s.series("net.link.rx", wifi, "iphlp", FAST);
    let unlisted_rx = s.series("net.link.rx", unlisted, "iphlp", FAST);
    let none = SampleFlags::NONE;
    s.put(
        FAST,
        NOW - 30,
        &[
            (wired_rx, 12_500_000.0, none),
            (wifi_rx, 12_500_000.0, none),
            (unlisted_rx, 125_000_000.0, none),
        ],
    );
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let now = Timestamp::from_secs(NOW);
    let inventory = view.latest_inventory().expect("inventory");
    let mut links = wired_links(&view, &entries, inventory.as_ref(), now)
        .expect("read")
        .0;
    links.sort_by(|a, b| a.bits.total_cmp(&b.bits));
    let got: Vec<(f64, Option<f64>, Option<bool>)> = links
        .iter()
        .map(|l| (l.bits, l.max_bits, l.ethernet))
        .collect();
    assert_eq!(
        got,
        [(100e6, Some(2.5e9), Some(true)), (1e9, None, None)],
        "the Wi-Fi interface is left out; the unlisted one has no kind or speed"
    );
    let e = evaluate(&view, now).expect("evaluate");
    let d19 = e.day0.item(RuleId::D19, Check::DayZero).expect("D19");
    assert_eq!(d19.state, State::Advised, "{}", d19.summary);
    assert!(
        d19.summary.starts_with(
            "A wired Ethernet adapter that supports up to 2.5 Gbit/s is linked at 100 Mbit/s"
        ),
        "{}",
        d19.summary
    );
    assert!(!format!("{d19:?}").contains("00000000-0000"));
}

/// Item 419 (AGENTS.md §15): inventory values no adapter has (an unknown kind, a speed that is no `<n> Mbit/s`, 0, or
/// above 1 Tbit/s) are not known, and a link at 100 Mbit/s with them stays information.
#[test]
fn absurd_inventory_kinds_and_speeds_are_not_known() {
    for (kind, speed) in [
        ("cable", "1000 Mbit/s"),
        ("wired", "0 Mbit/s"),
        ("wired", "1000000000 Mbit/s"),
        ("wired", "1 Gbit/s"),
        ("wired", "-1000 Mbit/s"),
        ("wired", "NaN Mbit/s"),
        ("", ""),
    ] {
        let dir = TestDir::new("advice-419-links-absurd");
        let mut s = Store::new(&dir);
        let wired = EntityKey::net("{00000000-0000-0000-0000-00000000000a}").expect("key");
        record_inventory(
            &mut s,
            NOW - 3600,
            &[
                ("net.count", "1"),
                ("net.0.entity", wired.as_str()),
                ("net.0.kind", kind),
                ("net.0.speed_max", speed),
            ],
        );
        let rx = s.series("net.link.rx", wired, "iphlp", FAST);
        s.put(FAST, NOW - 30, &[(rx, 12_500_000.0, SampleFlags::NONE)]);
        let view = s.view(&dir);
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(NOW);
        let e = evaluate(&view, now).expect("evaluate");
        let d19 = e.day0.item(RuleId::D19, Check::DayZero).expect("D19");
        assert_eq!(d19.state, State::Ok, "{kind:?} {speed:?}: {}", d19.summary);
        let inventory = view.latest_inventory().expect("inventory");
        let links = wired_links(&view, &entries, inventory.as_ref(), now)
            .expect("read")
            .0;
        assert_eq!(links.len(), 1);
        assert!(
            links[0].max_bits.is_none() || kind != "wired",
            "{kind:?} {speed:?}: {links:?}"
        );
    }
}

/// The 1-minute group of the fill level and free space provider (sample group 4, `perfy_collect::groups`).
const MINUTE: GroupId = GroupId(4);
/// One MiB, the resolution of `disk.free`: the test values are whole MiB, so they are stored exactly.
const MIB: f64 = 1_048_576.0;

/// Item 419: the free space at the latest readings is the median of the 15 minutes up to the newest reading of the
/// last 24 h (of two, the upper one, so that a freed drive is not judged by its reading before), passed by model; a
/// reading older than 24 h, an implausible one and a disk without the series give nothing, never 0.
#[test]
fn drive_free_takes_the_median_of_the_latest_quarter_hour() {
    let dir = TestDir::new("advice-419-free");
    let mut s = Store::new(&dir);
    s.w.register_group(MINUTE, "1min", 60_000_000)
        .expect("group");
    let ssd_free = s.series("disk.free", ssd(), "volume", MINUTE);
    let hdd_free = s.series("disk.free", hdd(), "volume", MINUTE);
    let none = SampleFlags::NONE;
    let base = NOW - NOW.rem_euclid(60);
    s.put(MINUTE, base - 3 * DAY_S, &[(hdd_free, 9_000.0 * MIB, none)]);
    for (minutes_before, ssd, flags) in [
        (20, 50_000.0 * MIB, none),
        (5, 1_500.0 * MIB, none),
        (3, 2_500.0 * MIB, none),
        (2, 9e18, SampleFlags::IMPLAUSIBLE),
        (1, 2_000.0 * MIB, none),
    ] {
        s.put(
            MINUTE,
            base - minutes_before * 60,
            &[(ssd_free, ssd, flags)],
        );
    }
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let now = Timestamp::from_secs(base + 30);
    let free = drive_free(&view, &entries, now).expect("read").0;
    let [d] = free.as_slice() else {
        panic!("one drive with a recent reading: {free:?}");
    };
    assert_eq!(d.model, SSD);
    assert_eq!(
        d.bytes,
        2_000.0 * MIB,
        "the median of 1 500, 2 500 and 2 000 MiB; 50 000 MiB is older than the quarter hour"
    );
    assert_eq!(d.at, Timestamp::from_secs(base - 60));
    assert!(!format!("{free:?}").contains("SN-PLACEHOLDER"));
    // Of two readings, the upper one: a drive freed a minute ago is judged by its new free space.
    let dir = TestDir::new("advice-419-free-two");
    let mut s = Store::new(&dir);
    s.w.register_group(MINUTE, "1min", 60_000_000)
        .expect("group");
    let id = s.series("disk.free", ssd(), "volume", MINUTE);
    s.put(MINUTE, base - 120, &[(id, 1_000.0 * MIB, none)]);
    s.put(MINUTE, base - 60, &[(id, 20_000.0 * MIB, none)]);
    let view = s.view(&dir);
    let entries = view.series().expect("catalogue");
    let free = drive_free(&view, &entries, now).expect("read").0;
    assert_eq!(free.first().map(|d| d.bytes), Some(20_000.0 * MIB));
    // A store without the series: no drive.
    let empty = TestDir::new("advice-419-free-none");
    let view = Store::new(&empty).view(&empty);
    let entries = view.series().expect("catalogue");
    assert!(drive_free(&view, &entries, now).expect("read").0.is_empty());
}

/// Item 419: D17 through `evaluate` on a store with the Windows disk in the inventory: below 3 GB advised (Warning),
/// below 11 GB advised (Info), from 11 GB ok; the Inputs paragraph names the read.
#[test]
fn the_free_space_of_the_windows_drive_gives_the_advice_through_evaluate() {
    for (free, state, warning) in [
        (2.1e9, State::Advised, true),
        (7.4e9, State::Advised, false),
        (412e9, State::Ok, false),
    ] {
        let dir = TestDir::new("advice-419-free-evaluate");
        let mut s = Store::new(&dir);
        s.w.register_group(MINUTE, "1min", 60_000_000)
            .expect("group");
        record_inventory(
            &mut s,
            NOW - 3600,
            &[
                ("disk.count", "1"),
                ("disk.0.model", SSD),
                ("disk.0.class", "nvme"),
                ("disk.0.volumes", "C:"),
                ("disk.0.system", "yes"),
            ],
        );
        let id = s.series("disk.free", ssd(), "volume", MINUTE);
        s.put(MINUTE, NOW - 120, &[(id, free, SampleFlags::NONE)]);
        let view = s.view(&dir);
        let e = evaluate(&view, Timestamp::from_secs(NOW)).expect("evaluate");
        let d17 = e.day0.item(RuleId::D17, Check::DayZero).expect("D17");
        assert_eq!(d17.state, state, "{free}: {}", d17.summary);
        assert_eq!(
            d17.severity == perfy_analyze::advice::Severity::Warning,
            warning,
            "{free}: {}",
            d17.summary
        );
        assert!(
            e.inputs.contains(
                "Free space on the Windows drive (free space of the disks over the last 24 h): 1 drive"
            ),
            "{}",
            e.inputs
        );
    }
}

/// Item 419 (storage-format.md §10, a new catalogue metric): a store whose disk has fill levels from before the free
/// space series existed reads those minutes as not measured, never 0, and D17 decides from the free space written
/// after the series was added; before any such reading it states the fill level as information and names the input.
#[test]
fn minutes_stored_before_the_free_space_series_read_as_not_measured() {
    let dir = TestDir::new("advice-419-free-upgrade");
    let mut s = Store::new(&dir);
    s.w.register_group(MINUTE, "1min", 60_000_000)
        .expect("group");
    record_inventory(
        &mut s,
        NOW - 7200,
        &[
            ("disk.count", "1"),
            ("disk.0.model", SSD),
            ("disk.0.class", "nvme"),
            ("disk.0.volumes", "C:"),
            ("disk.0.system", "yes"),
        ],
    );
    let fill = s.series("disk.fill", ssd(), "volume", MINUTE);
    let writes = s.series("disk.write.bytes", ssd(), "pdh", FAST);
    let base = NOW - NOW.rem_euclid(60);
    let upgrade = base - 30 * 60;
    let none = SampleFlags::NONE;
    // A collector before item 419: the fill level alone, from 40 to 31 minutes before `base`.
    for m in (31..=40).rev() {
        s.put(MINUTE, base - m * 60, &[(fill, 0.95, none)]);
    }
    s.put(FAST, base - 35 * 60, &[(writes, 1e6, none)]);
    s.w.stage().expect("stage");
    {
        // D17 at the upgrade: the fill level as information, with the free space named as missing.
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let e = evaluate(&view, Timestamp::from_secs(upgrade)).expect("evaluate");
        let d17 = e.day0.item(RuleId::D17, Check::DayZero).expect("D17");
        assert_eq!(d17.state, State::Ok, "{}", d17.summary);
        assert!(d17.summary.contains("95 % full"), "{}", d17.summary);
        assert!(
            d17.missing
                .iter()
                .any(|m| m.starts_with("telemetry disk.free of")),
            "{:?}",
            d17.missing
        );
    }
    // The upgraded collector adds the series: its first sample is after the upgrade.
    let free =
        s.w.register_series(
            &metrics::desc("disk.free", ssd(), "volume").expect("desc"),
            MINUTE,
            Timestamp::from_secs(upgrade),
        )
        .expect("series");
    let stored = 2_289.0 * MIB;
    for m in (1..=10).rev() {
        s.put(
            MINUTE,
            base - m * 60,
            &[(fill, 0.95, none), (free, stored, none)],
        );
    }
    let view = s.view(&dir);
    let read = view
        .read_series(
            free,
            Timestamp::from_secs(base - 60 * 60),
            Timestamp::from_secs(base),
        )
        .expect("read");
    let (earlier, later): (
        Vec<&perfy_store::reader::RawPoint>,
        Vec<&perfy_store::reader::RawPoint>,
    ) = read
        .points
        .iter()
        .partition(|p| p.ts < Timestamp::from_secs(upgrade));
    assert!(
        earlier.iter().all(|p| p.value.is_none()),
        "a free space before the series existed: {earlier:?}"
    );
    assert!(later.iter().any(|p| p.value == Some(stored)), "{later:?}");
    assert!(!read.points.iter().any(|p| p.value == Some(0.0)));
    let e = evaluate(&view, Timestamp::from_secs(base + 30)).expect("evaluate");
    let d17 = e.day0.item(RuleId::D17, Check::DayZero).expect("D17");
    assert_eq!(d17.state, State::Advised, "{}", d17.summary);
    assert_eq!(d17.severity, perfy_analyze::advice::Severity::Warning);
    assert!(d17.missing.is_empty(), "{:?}", d17.missing);
}

/// Item 519 (BC-3329, 519-correctness-2): the Inputs line of the inventory changes names the event rows their read
/// refused, with the reason of the newest (by id): a change whose bits name neither value, then an older one over the
/// payload cap stored after it. The change that decodes is counted; before the damage the line had no such words.
#[test]
fn the_inputs_line_of_the_changes_names_the_rows_their_read_refused() {
    let dir = TestDir::new("advice-519-refused-changes");
    // A store with the groups staged; each evaluation reads through a view opened after the rows it should see.
    drop(Store::new(&dir).view(&dir));
    let now = Timestamp::from_secs(NOW);
    let line = |view: &StoreView| {
        let e = evaluate(view, now).expect("evaluate");
        e.inputs
            .lines()
            .find(|l| l.contains("inventory change event"))
            .map(str::to_owned)
    };
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    perfy_store::event::insert(
        &conn,
        &perfy_store::event::Event::InventoryChange {
            ts: Timestamp::from_secs(NOW - 2 * DAY_S),
            key: "bios.version".to_owned(),
            old: Some("1".to_owned()),
            new: Some("2".to_owned()),
        },
    )
    .expect("change");
    let clean = line(&StoreView::open(&dir.join("perfy.db")).expect("view"));
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 6, x'00')",
        [Timestamp::from_secs(NOW - DAY_S).micros()],
    )
    .expect("undecodable change");
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 6, zeroblob(?2))",
        (
            Timestamp::from_secs(NOW - 3 * DAY_S).micros(),
            i64::try_from(perfy_store::event::MAX_PAYLOAD + 1).expect("cap"),
        ),
    )
    .expect("change over the cap");
    drop(conn);
    let since = crate::format::utc(before(now, CHANGE_DAYS * DAY_US));
    assert_eq!(
        (
            clean,
            line(&StoreView::open(&dir.join("perfy.db")).expect("view"))
        ),
        (
            Some(format!("  1 inventory change event since {since}")),
            Some(format!(
                "  1 inventory change event since {since}; 2 stored event row(s) since then could not be read (the \
                 newest: event payload size in bytes exceeds the limit of 2150): a change they record may be missing"
            ))
        )
    );
}
