//! Item 410: the inputs of D16 (drive health), D18 (power settings) and D19 (wired link speed) read from real stores,
//! and the items they give through `evaluate`; absent, implausible and out-of-window readings never fire an item.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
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
    let mut drives = drive_health(&view, &entries, now).expect("read");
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
    let drives = drive_health(&view, &entries, Timestamp::from_secs(NOW)).expect("read");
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
    let links = wired_links(&view, &entries, now).expect("read");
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
