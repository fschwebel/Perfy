//! D11 inputs over real stores (SSD-FILL): the per-minute long writes and daily fill levels read from the store
//! give the advice the SSD fill rule computes.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use perfy_analyze::advice::{Check, Item, RuleId, State};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::inventory::Item as InvItem;
use perfy_model::metrics;
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

/// 2026-10-01T00:00:00Z, a UTC midnight.
const DAY0: i64 = 1_790_812_800;
const DAY_S: i64 = 86_400;
const MODEL: &str = "Fixture TLC SSD 2TB";
const MB: f64 = 1e6;

fn column(index: u32, min: f64, mean: f64, count: u64) -> Column {
    Column {
        index,
        first: min,
        min,
        max: mean,
        last: mean,
        mean,
        count,
    }
}

#[test]
fn long_writes_are_full_minutes_above_the_rate_in_runs_of_two() {
    let fast = |i| column(i, 60.0 * MB, 400.0 * MB, 60);
    let cols = [
        // A lone fast minute is not a long write.
        fast(0),
        column(1, 1.0 * MB, 300.0 * MB, 60),
        // Two in a row are.
        fast(5),
        fast(6),
        // A minute missing a second breaks the run.
        fast(8),
        column(9, 60.0 * MB, 400.0 * MB, 59),
        fast(10),
        // A gap in the indexes too.
        fast(20),
        fast(22),
        // Absurd values are no data.
        column(30, f64::NAN, 400.0 * MB, 60),
        column(31, 60.0 * MB, f64::INFINITY, 60),
        // Three in a row.
        fast(40),
        fast(41),
        column(42, 70.0 * MB, 200.0 * MB, 60),
    ];
    assert_eq!(
        long_write_rates(&cols, 60),
        [400.0 * MB, 400.0 * MB, 400.0 * MB, 400.0 * MB, 200.0 * MB]
    );
    assert!(long_write_rates(&cols, 0).is_empty(), "no sampling period");
    assert!(long_write_rates(&[], 60).is_empty());
}

/// A store with one disk: its daily fill levels (one `disk.fill` sample at noon) and, each day, a run of
/// `minutes` long-write minutes at `mb_s` from 13:00 (1 Hz `disk.write.bytes`), and an inventory naming the disk
/// `class`.
struct Fixture {
    w: Writer,
    fill: SeriesId,
    writes: SeriesId,
}

const FAST: GroupId = GroupId(1);
const MINUTE: GroupId = GroupId(4);

impl Fixture {
    fn new(dir: &TestDir, class: &str, with_fill: bool) -> Fixture {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&w);
        let items: Vec<InvItem> = [
            ("disk.count", "1"),
            ("disk.0.model", MODEL),
            ("disk.0.class", class),
            ("disk.0.volumes", "D:"),
        ]
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("item"))
        .collect();
        w.record_inventory(&Snapshot::new(Timestamp::from_secs(DAY0), items).expect("snapshot"))
            .expect("inventory");
        w.register_group(FAST, "1s", 1_000_000).expect("group");
        w.register_group(MINUTE, "1min", 60_000_000).expect("group");
        let t0 = Timestamp::from_secs(DAY0);
        let disk = EntityKey::disk(MODEL, "SN-PLACEHOLDER").expect("key");
        let writes = w
            .register_series(
                &metrics::desc("disk.write.bytes", disk.clone(), "pdh").expect("desc"),
                FAST,
                t0,
            )
            .expect("series");
        let fill = if with_fill {
            w.register_series(
                &metrics::desc("disk.fill", disk, "volume").expect("desc"),
                MINUTE,
                t0,
            )
            .expect("series")
        } else {
            SeriesId(u32::MAX)
        };
        Fixture { w, fill, writes }
    }

    /// One `disk.fill` reading at `secs` (UTC seconds).
    fn fill_at(&mut self, secs: i64, fill: f64) {
        self.w
            .accept(&GroupFrame {
                group: MINUTE,
                tick: Timestamp::from_secs(secs),
                samples: vec![(
                    self.fill,
                    Sample {
                        value: Some(fill),
                        flags: SampleFlags::NONE,
                    },
                )],
            })
            .expect("fill");
    }

    fn day(&mut self, n: i64, fill: Option<f64>, minutes: i64, mb_s: f64) {
        let day = DAY0 + n * DAY_S;
        if let Some(f) = fill {
            self.fill_at(day + 12 * 3600, f);
        }
        for s in 0..minutes * 60 {
            self.w
                .accept(&GroupFrame {
                    group: FAST,
                    tick: Timestamp::from_secs(day + 13 * 3600 + s),
                    samples: vec![(
                        self.writes,
                        Sample {
                            value: Some(mb_s * MB),
                            flags: SampleFlags::NONE,
                        },
                    )],
                })
                .expect("writes");
        }
    }

    /// Ten days filling from 60 % to 64 % with 3 min of long writes at `before` MB/s, then four days at 80 % to
    /// 85 % with 4 min at `after` MB/s.
    fn filling(mut self, before: f64, after: f64) -> Self {
        for n in 0..10 {
            self.day(n, Some(0.60 + 0.004 * n as f64), 3, before);
        }
        for (n, f) in [(10, 0.80), (11, 0.82), (12, 0.84), (13, 0.85)] {
            self.day(n, Some(f), 4, after);
        }
        self
    }

    /// The D11 item as of day 14 at noon.
    fn d11(mut self, dir: &TestDir) -> Item {
        self.w.stage().expect("stage");
        drop(self.w);
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let now = Timestamp::from_secs(DAY0 + 14 * DAY_S + 12 * 3600);
        let e = crate::advice_cmd::evaluate(&view, now).expect("evaluate");
        e.day0
            .item(RuleId::D11, Check::DayZero)
            .expect("D11")
            .clone()
    }
}

#[test]
fn a_drive_that_filled_up_and_wrote_slower_is_advised_with_both_figures() {
    let dir = TestDir::new("advice-drive-filling");
    let item = Fixture::new(&dir, "nvme", true)
        .filling(480.0, 120.0)
        .d11(&dir);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    for part in [
        "The Fixture TLC SSD 2TB drive (D:) is 85 % full",
        "120 MB/s over 16 min in total on 4 days at 80 % to 85 % full",
        "480 MB/s over 30 min in total on 10 days at 60 % to 64 % full",
    ] {
        assert!(item.summary.contains(part), "{part:?} in {}", item.summary);
    }
    assert!(!item.summary.contains("SN-PLACEHOLDER"));
}

#[test]
fn a_full_drive_without_a_drop_is_ok() {
    let dir = TestDir::new("advice-drive-no-drop");
    let item = Fixture::new(&dir, "nvme", true)
        .filling(480.0, 470.0)
        .d11(&dir);
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(item.summary.contains("85 % full"), "{}", item.summary);
}

/// 370 (BC-3076): a drive freed on the evaluation's day is judged by its latest reading; before, the day's highest
/// (95 % at 00:30) kept it full and advised until the next UTC day.
#[test]
fn a_drive_freed_before_the_evaluation_is_judged_by_its_latest_reading() {
    let dir = TestDir::new("advice-drive-freed");
    let mut f = Fixture::new(&dir, "nvme", true).filling(480.0, 120.0);
    f.fill_at(DAY0 + 14 * DAY_S + 1800, 0.95);
    f.fill_at(DAY0 + 14 * DAY_S + 6 * 3600, 0.62);
    let item = f.d11(&dir);
    assert_eq!(item.state, State::Ok, "{}", item.summary);
}

/// 370: the latest reading is the newest one before the evaluation time; a later one (an evaluation as of a past
/// time) is not taken.
#[test]
fn the_latest_fill_is_read_up_to_the_evaluation_time() {
    let dir = TestDir::new("advice-drive-latest");
    let mut f = Fixture::new(&dir, "nvme", true);
    f.fill_at(DAY0 + 6 * 3600, 0.62);
    f.fill_at(DAY0 + 18 * 3600, 0.95);
    let Fixture { mut w, .. } = f;
    w.stage().expect("stage");
    drop(w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let entries = view.series().expect("catalogue");
    let read = drive_writes(
        &view,
        &entries,
        None,
        Timestamp::from_secs(DAY0 + 12 * 3600),
    )
    .expect("read");
    let latest = read.drives[0]
        .latest_fill
        .expect("a reading in the last 24 h");
    assert!((latest.fill - 0.62).abs() < 1e-3, "{latest:?}");
}

/// The drive read of the fixture's store as of `now_secs` (UTC seconds).
fn read_at(f: Fixture, dir: &TestDir, now_secs: i64) -> DriveRead {
    let Fixture { mut w, .. } = f;
    w.stage().expect("stage");
    drop(w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let entries = view.series().expect("catalogue");
    drive_writes(&view, &entries, None, Timestamp::from_secs(now_secs)).expect("read")
}

/// 375 (review F06 of 370): the level is the median of the readings of the 15 minutes up to the newest one, so one
/// odd reading (a volume briefly unmounted) does not decide; its time is the newest reading's minute (F04). Before,
/// the newest reading alone, 30 %, was the level.
#[test]
fn one_odd_latest_reading_does_not_decide_the_level() {
    let dir = TestDir::new("advice-drive-median");
    let mut f = Fixture::new(&dir, "nvme", true);
    let base = DAY0 + 6 * 3600;
    for m in 0..14 {
        f.fill_at(base + m * 60, 0.80);
    }
    f.fill_at(base + 14 * 60, 0.30);
    // Review F05 of 375: an evaluation time off the minute grid keeps the reading's minute.
    let latest = read_at(f, &dir, DAY0 + 12 * 3600 + 37).drives[0]
        .latest_fill
        .expect("a level");
    assert_eq!(
        ((latest.fill * 100.0).round(), latest.at),
        (80.0, Timestamp::from_secs(base + 14 * 60))
    );
}

/// 375 (review F05 of 370): the level comes from raw samples only; past raw retention a column's last is a rollup
/// bucket's mean, so the rule takes the newest day's highest, dated.
#[test]
fn the_level_is_taken_from_raw_samples_only() {
    let dir = TestDir::new("advice-drive-raw-only");
    let mut f = Fixture::new(&dir, "nvme", true);
    f.fill_at(DAY0 + 6 * 3600, 0.62);
    f.w.stage().expect("stage");
    // The raw data before 11:00 was deleted: the 24 h before 12:00 come from the rollups.
    f.w.connection()
        .execute(
            "INSERT OR REPLACE INTO job_state (name, done_until) VALUES (?1, ?2)",
            (
                perfy_store::jobs::RETENTION_RAW_KEY,
                (DAY0 + 11 * 3600) * 1_000_000,
            ),
        )
        .expect("mark");
    let read = read_at(f, &dir, DAY0 + 12 * 3600);
    assert_eq!(read.drives[0].latest_fill, None);
    assert_eq!(read.drives[0].days.len(), 1, "the day's highest stays");
}

/// 375 (review F07 of 370): an evaluation as of a past time takes none of the newest day's later data: its highest
/// and its write minutes stop at the evaluation time (before, the 95 % at 12:00 and the writes at 13:00 counted for
/// an evaluation at 11:00).
#[test]
fn the_newest_day_is_read_up_to_the_evaluation_time() {
    let dir = TestDir::new("advice-drive-newest-day");
    let mut f = Fixture::new(&dir, "nvme", true);
    f.fill_at(DAY0 + 6 * 3600, 0.62);
    f.day(0, Some(0.95), 4, 300.0);
    let read = read_at(f, &dir, DAY0 + 11 * 3600);
    let newest = read.drives[0].days.last().expect("the day");
    assert_eq!(
        (
            newest.fill.map(|f| (f * 100.0).round()),
            newest.long_write_rates.len()
        ),
        (Some(62.0), 0)
    );
}

/// Review F03 of 375: within one hour too: an evaluation at 11:30 takes none of the 95 % read at 11:45 (one
/// column over the part-day read the hour rollups, whose 11:00 bucket held it).
#[test]
fn the_newest_days_highest_stops_at_the_evaluation_time_within_an_hour() {
    let dir = TestDir::new("advice-drive-newest-hour");
    let mut f = Fixture::new(&dir, "nvme", true);
    f.fill_at(DAY0 + 11 * 3600, 0.62);
    f.fill_at(DAY0 + 11 * 3600 + 45 * 60, 0.95);
    let read = read_at(f, &dir, DAY0 + 11 * 3600 + 30 * 60);
    let newest = read.drives[0].days.last().expect("the day");
    assert_eq!(newest.fill.map(|f| (f * 100.0).round()), Some(62.0));
}

/// Review F04 of 375: of two readings in the 15 minutes, the lower one is the level, so one high reading does not
/// keep a freed drive judged full (the upper middle was taken).
#[test]
fn of_two_readings_the_lower_is_the_level() {
    let dir = TestDir::new("advice-drive-two-readings");
    let mut f = Fixture::new(&dir, "nvme", true);
    f.fill_at(DAY0 + 6 * 3600, 0.62);
    f.fill_at(DAY0 + 6 * 3600 + 60, 0.95);
    let latest = read_at(f, &dir, DAY0 + 12 * 3600).drives[0]
        .latest_fill
        .expect("a level");
    assert_eq!((latest.fill * 100.0).round(), 62.0);
}

/// Review F06 of 375: a drive whose history read failed after its latest-level read failed is named once, as left
/// without days; the latest-level error is named only for a drive that keeps its days.
#[test]
fn a_drive_left_without_days_is_not_named_for_its_latest_level() {
    let dir = TestDir::new("advice-drive-both-errors");
    let mut f = Fixture::new(&dir, "nvme", true);
    for n in 0..5 {
        f.day(n, Some(0.5), 2, 300.0);
    }
    f.w.stage().expect("stage");
    drop(f.w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let mut entries = view.series().expect("catalogue");
    // A second drive whose fill series is the fixture's and whose write series names no stored series.
    let other = EntityKey::disk("Fixture QLC SSD 1TB", "SN-PLACEHOLDER")
        .expect("key")
        .to_string();
    let copies: Vec<SeriesEntry> = entries
        .iter()
        .filter(|e| matches!(e.metric.as_str(), "disk.write.bytes" | "disk.fill"))
        .map(|e| SeriesEntry {
            id: if e.metric == "disk.write.bytes" {
                SeriesId(u32::MAX - 2)
            } else {
                e.id
            },
            entity: other.clone(),
            ..e.clone()
        })
        .collect();
    entries.extend(copies);
    let failing = |_: &StoreView, _: &SeriesEntry, _: Timestamp| -> Result<LatestKnown, String> {
        Err("disk.fill (latest): no such series".to_owned())
    };
    let now = Timestamp::from_secs(DAY0 + 4 * DAY_S + 20 * 3600);
    let read = read_drives_with(
        &view,
        &entries,
        None,
        now,
        (DRIVES_MAX, DRIVE_WRITE_DAYS_MAX),
        &failing,
    )
    .expect("read");
    assert_eq!(
        read.latest_errors,
        [format!("{MODEL}: disk.fill (latest): no such series")]
    );
    assert!(
        read.errors.len() == 1
            && read.errors[0].starts_with("Fixture QLC SSD 1TB: disk.write.bytes: "),
        "{:?}",
        read.errors
    );
}

/// 375 (review F02 and F03 of 370): a store error on the latest-level read leaves the drive its days and is named
/// apart, as the latest read's; before, it dropped the drive's whole history like an error on its days.
#[test]
fn a_latest_level_error_keeps_the_drives_days_and_is_named() {
    let dir = TestDir::new("advice-drive-latest-error");
    let mut f = Fixture::new(&dir, "nvme", true);
    for n in 0..5 {
        f.day(n, Some(0.5), 2, 300.0);
    }
    f.w.stage().expect("stage");
    drop(f.w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let entries = view.series().expect("catalogue");
    let failing = |_: &StoreView, _: &SeriesEntry, _: Timestamp| -> Result<LatestKnown, String> {
        Err("disk.fill (latest): no such series".to_owned())
    };
    let now = Timestamp::from_secs(DAY0 + 4 * DAY_S + 20 * 3600);
    let read = read_drives_with(
        &view,
        &entries,
        None,
        now,
        (DRIVES_MAX, DRIVE_WRITE_DAYS_MAX),
        &failing,
    )
    .expect("read");
    assert_eq!(
        (
            read.drives[0].days.len(),
            read.drives[0].latest_fill,
            read.errors.len(),
            read.latest_errors.clone()
        ),
        (
            5,
            None,
            0,
            vec![format!("{MODEL}: disk.fill (latest): no such series")]
        )
    );
}

/// BC-2952 (item 302): a hard disk whose inventory model keeps a double space of its ids is known as one by the model
/// its entity key holds, the run collapsed; compared whole, its write data was read.
#[test]
fn a_hard_disk_is_known_whatever_the_whitespace_runs_of_its_model() {
    let items: Vec<InvItem> = [
        ("disk.count", "2"),
        ("disk.0.model", "Fixture  Archive HDD"),
        ("disk.0.class", "hdd"),
        ("disk.1.model", MODEL),
        ("disk.1.class", "nvme"),
    ]
    .iter()
    .map(|(k, v)| InvItem::new(k, v).expect("item"))
    .collect();
    let s = Snapshot::new(Timestamp::from_secs(DAY0), items).expect("snapshot");
    let key = EntityKey::disk("Fixture  Archive HDD", "SN-PLACEHOLDER").expect("key");
    let model = disk_model(key.as_str()).expect("a model");
    assert_eq!(model, "Fixture Archive HDD");
    assert!(hard_disk(Some(&s), &model));
    assert!(!hard_disk(Some(&s), MODEL));
}

#[test]
fn a_hard_disk_is_not_applicable() {
    let dir = TestDir::new("advice-drive-hdd");
    let item = Fixture::new(&dir, "hdd", true)
        .filling(200.0, 60.0)
        .d11(&dir);
    assert_eq!(item.state, State::NotApplicable, "{}", item.summary);
}

#[test]
fn missing_fill_levels_give_insufficient_evidence() {
    let dir = TestDir::new("advice-drive-no-fill");
    let mut f = Fixture::new(&dir, "nvme", false);
    for n in 0..14 {
        f.day(n, None, 4, 300.0);
    }
    let item = f.d11(&dir);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.missing.iter().any(|m| m.contains("disk.fill")),
        "{:?}",
        item.missing
    );
}

/// Two disks of one model are two drives (keyed by entity, passed by model, never with the serial); a disk
/// without a write rate is not passed.
#[test]
fn two_disks_of_one_model_are_two_drives() {
    let dir = TestDir::new("advice-drive-two");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    crate::analytics::tests::no_flush(&w);
    w.register_group(FAST, "1s", 1_000_000).expect("group");
    let t0 = Timestamp::from_secs(DAY0);
    for (metric, model, serial) in [
        ("disk.write.bytes", MODEL, "SN-A"),
        ("disk.write.bytes", MODEL, "SN-B"),
        ("disk.write.bytes", "Other", "SN-C"),
        ("disk.read.bytes", "Fixture HDD", "SN-D"),
    ] {
        let key = EntityKey::disk(model, serial).expect("key");
        let d = metrics::desc(metric, key, "pdh").expect("desc");
        w.register_series(&d, FAST, t0).expect("register");
    }
    w.stage().expect("stage");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let read = drive_writes(
        &view,
        &view.series().expect("catalogue"),
        None,
        Timestamp::from_secs(DAY0 + DAY_S),
    )
    .expect("read");
    let models: Vec<&str> = read.drives.iter().map(|d| d.model.as_str()).collect();
    assert_eq!(models, [MODEL, MODEL, "Other"]);
    assert!(read.drives.iter().all(|d| d.days.is_empty()));
}

/// BOUND (BC-975): at most [`DRIVE_WRITE_DAYS_MAX`] day reads of write minutes, the newest first; an interrupted
/// job ends the read.
#[test]
fn the_write_minutes_are_read_for_a_bounded_number_of_days_and_stop_when_interrupted() {
    let dir = TestDir::new("advice-drive-bound");
    let mut f = Fixture::new(&dir, "nvme", true);
    for n in 0..20 {
        f.day(n, Some(0.5), 2, 300.0);
    }
    f.w.stage().expect("stage");
    drop(f.w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let entries = view.series().expect("catalogue");
    let now = Timestamp::from_secs(DAY0 + 19 * DAY_S + 20 * 3600);
    let read = read_drives(&view, &entries, None, now, (DRIVES_MAX, 5)).expect("read");
    assert_eq!(
        (read.fill_days, read.write_days, read.not_read),
        (20, 5, 15)
    );
    let with_rates: Vec<i64> = read.drives[0]
        .days
        .iter()
        .filter(|d| !d.long_write_rates.is_empty())
        .map(|d| (d.day.micros() / 1_000_000 - DAY0) / DAY_S)
        .collect();
    assert_eq!(with_rates, [15, 16, 17, 18, 19], "the newest days");
    assert_eq!(read.drives[0].days[19].long_write_rates.len(), 2);
    let interrupt = perfy_store::interrupt::Interrupt::new();
    interrupt.interrupt();
    let r = perfy_store::interrupt::scope(&interrupt, || drive_writes(&view, &entries, None, now));
    assert!(r.is_err(), "{r:?}");
}

/// The fixture's store with five days of fill levels and long writes, and its catalogue with a second drive of
/// another model appended, whose `disk.fill` entry names no stored series (its read is a store error).
fn with_a_failing_drive(dir: &TestDir) -> (StoreView, Vec<SeriesEntry>, Timestamp) {
    let mut f = Fixture::new(dir, "nvme", true);
    for n in 0..5 {
        f.day(n, Some(0.5), 2, 300.0);
    }
    f.w.stage().expect("stage");
    drop(f.w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let mut entries = view.series().expect("catalogue");
    let other = EntityKey::disk("Fixture QLC SSD 1TB", "SN-PLACEHOLDER")
        .expect("key")
        .to_string();
    let copies: Vec<SeriesEntry> = entries
        .iter()
        .filter(|e| matches!(e.metric.as_str(), "disk.write.bytes" | "disk.fill"))
        .map(|e| SeriesEntry {
            id: if e.metric == "disk.fill" {
                SeriesId(u32::MAX - 1)
            } else {
                e.id
            },
            entity: other.clone(),
            ..e.clone()
        })
        .collect();
    entries.extend(copies);
    (
        view,
        entries,
        Timestamp::from_secs(DAY0 + 4 * DAY_S + 20 * 3600),
    )
}

/// FILL-HARDEN (N2-review-2026-10-14-fill I3, AGENTS.md §15): a store error on one drive's history leaves that
/// drive without days and names it; the other drive keeps its fill levels and long writes (before, the first error
/// passed every drive without days).
#[test]
fn a_store_error_on_one_drive_leaves_the_other_drives_their_days() {
    let dir = TestDir::new("advice-drive-one-error");
    let (view, entries, now) = with_a_failing_drive(&dir);
    let read = drive_writes(&view, &entries, None, now).expect("read");
    let days: Vec<(&str, usize)> = read
        .drives
        .iter()
        .map(|d| (d.model.as_str(), d.days.len()))
        .collect();
    assert_eq!(days, [("Fixture QLC SSD 1TB", 0), (MODEL, 5)]);
    assert_eq!((read.fill_days, read.write_days), (5, 5));
    assert_eq!(read.errors.len(), 1, "{:?}", read.errors);
    assert!(
        read.errors[0].starts_with("Fixture QLC SSD 1TB: disk.fill: "),
        "{:?}",
        read.errors
    );
    // Item 558 (BC-3443): the drive's fill level and write readings are named as readings that could not be read, for
    // the rules, never left as a drive with no fill level stored.
    let entries: Vec<(&str, &str, u64)> = read
        .error_entries
        .iter()
        .map(|n| (n.metric.as_str(), n.entity.as_str(), n.seconds))
        .collect();
    assert_eq!(
        entries,
        [
            ("disk.fill", "Fixture QLC SSD 1TB", 0),
            ("disk.write.bytes", "Fixture QLC SSD 1TB", 0)
        ]
    );
    assert!(
        read.error_entries
            .iter()
            .all(|n| n.cause.starts_with("disk.fill: ") && n.is_read_error()),
        "{:?}",
        read.error_entries
    );
}

/// Review 557-correctness-2: of two drives of one model, the one whose history read failed carries the entries of the
/// readings it could not read ([`DriveWrites::not_read`], what D11 reads); its twin, read whole, carries none. Before,
/// the entries were matched by model only, so D11 took the twin's readings as not read too.
#[test]
fn a_store_error_on_one_of_two_drives_of_one_model_is_that_drives_own() {
    let dir = TestDir::new("advice-drive-twin-error");
    let mut f = Fixture::new(&dir, "nvme", true);
    for n in 0..5 {
        f.day(n, Some(0.5), 2, 300.0);
    }
    f.w.stage().expect("stage");
    drop(f.w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let mut entries = view.series().expect("catalogue");
    let twin = EntityKey::disk(MODEL, "SN-TWIN").expect("key").to_string();
    let copies: Vec<SeriesEntry> = entries
        .iter()
        .filter(|e| matches!(e.metric.as_str(), "disk.write.bytes" | "disk.fill"))
        .map(|e| SeriesEntry {
            id: if e.metric == "disk.fill" {
                SeriesId(u32::MAX - 1)
            } else {
                e.id
            },
            entity: twin.clone(),
            ..e.clone()
        })
        .collect();
    entries.extend(copies);
    let now = Timestamp::from_secs(DAY0 + 4 * DAY_S + 20 * 3600);
    let read = drive_writes(&view, &entries, None, now).expect("read");
    let own: Vec<(usize, Vec<&str>)> = read
        .drives
        .iter()
        .map(|d| {
            (
                d.days.len(),
                d.not_read.iter().map(|n| n.metric.as_str()).collect(),
            )
        })
        .collect();
    let mut own_sorted = own.clone();
    own_sorted.sort();
    assert_eq!(
        own_sorted,
        [(0, vec!["disk.fill", "disk.write.bytes"]), (5, Vec::new())],
        "{own:?}"
    );
}

/// FILL-HARDEN (I2): the history of at most [`DRIVES_MAX`] drives is read, in (model, entity) order; the others are
/// passed without days and counted.
#[test]
fn the_history_of_a_bounded_number_of_drives_is_read() {
    let dir = TestDir::new("advice-drive-cap");
    let (view, entries, now) = with_a_failing_drive(&dir);
    let read = read_drives(&view, &entries, None, now, (1, DRIVE_WRITE_DAYS_MAX)).expect("read");
    let days: Vec<usize> = read.drives.iter().map(|d| d.days.len()).collect();
    assert_eq!(
        (days, read.drives_not_read, read.errors.len()),
        (vec![0, 0], 1, 1),
        "the first drive in order is read (and fails), the second is not"
    );
    assert_eq!(DRIVES_MAX, 64);
}

/// Item 557: flips the last byte of the stored rows that `sql` selects (`id, data`) in `table`, checked to be at least
/// one.
fn spoil_rows(db: &std::path::Path, table: &str, sql: &str, params: (i64, i64)) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let rows: Vec<(i64, Vec<u8>)> = {
        let mut st = conn.prepare(sql).expect("query");
        st.query_map(params, |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("rows")
            .map(|r| r.expect("row"))
            .collect()
    };
    assert!(!rows.is_empty(), "{sql} {params:?}");
    for (id, mut data) in rows {
        if let Some(last) = data.last_mut() {
            *last ^= 0xFF;
        }
        conn.execute(
            &format!("UPDATE {table} SET data = ?1 WHERE id = ?2"),
            (data, id),
        )
        .expect("spoil");
    }
}

/// The fixture's drive filling up and writing slower (14 days), with the Windows disk named in the inventory and its
/// free space read every minute from 20:00 on day 13 (its daily block); the daily job ran and the blocks up to day 14 at noon are sealed.
/// Returns the store's file and the evaluation time.
fn rolled_up(dir: &TestDir) -> (std::path::PathBuf, Timestamp) {
    let mut f = Fixture::new(dir, "nvme", true).filling(480.0, 120.0);
    let now = Timestamp::from_secs(DAY0 + 14 * DAY_S + 12 * 3600);
    let items: Vec<InvItem> = [
        ("disk.count", "1"),
        ("disk.0.model", MODEL),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "C:"),
        ("disk.0.system", "yes"),
    ]
    .iter()
    .map(|(k, v)| InvItem::new(k, v).expect("item"))
    .collect();
    f.w.record_inventory(
        &Snapshot::new(Timestamp::from_secs(DAY0 + 14 * DAY_S), items).expect("snapshot"),
    )
    .expect("inventory");
    let disk = EntityKey::disk(MODEL, "SN-PLACEHOLDER").expect("key");
    let free =
        f.w.register_series(
            &metrics::desc("disk.free", disk, "volume").expect("desc"),
            MINUTE,
            Timestamp::from_secs(DAY0),
        )
        .expect("series");
    for m in 0..240 {
        f.w.accept(&GroupFrame {
            group: MINUTE,
            tick: Timestamp::from_secs(DAY0 + 13 * DAY_S + 20 * 3600 + m * 60),
            samples: vec![(
                free,
                Sample {
                    value: Some(50e9),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("free");
    }
    f.w.stage().expect("stage");
    f.w.run_daily(now, &perfy_store::jobs::JobPolicy::default())
        .expect("daily job");
    f.w.seal_due(now).expect("seal");
    f.w.stage().expect("stage");
    drop(f.w);
    (dir.join("perfy.db"), now)
}

/// The D11 and D17 items of the store `db` as of `now`, and the Inputs paragraph.
fn items_of(db: &std::path::Path, now: Timestamp) -> (Item, Item, String) {
    let view = StoreView::open(db).expect("view");
    let e = crate::advice_cmd::evaluate(&view, now).expect("evaluate");
    let item = |rule| e.day0.item(rule, Check::DayZero).expect("item").clone();
    (item(RuleId::D11), item(RuleId::D17), e.inputs)
}

/// Item 557 (BC-977): D11 reads the days' highest fill levels as one envelope over its 90 days, from the rollups.
/// With the ten emptier days' `disk.fill` rollups spoiled, those days are not read, never days without a fill level:
/// D11 does not judge the drive and names the series. Before, it advised the drive as full with "no day at most 65 %
/// full was recorded to compare them with" (low confidence), while ten such days are stored.
#[test]
fn d11_takes_fill_rollups_that_do_not_decode_as_not_read() {
    let dir = TestDir::new("advice-drive-rollups");
    let (db, now) = rolled_up(&dir);
    let (d11, _, _) = items_of(&db, now);
    assert_eq!(d11.state, State::Advised, "{}", d11.summary);
    let fill = StoreView::open(&db)
        .expect("view")
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "disk.fill")
        .expect("fill");
    spoil_rows(
        &db,
        "rollup",
        "SELECT id, data FROM rollup WHERE series = ?1 AND day < ?2",
        (i64::from(fill.id.0), (DAY0 + 10 * DAY_S) * 1_000_000),
    );
    let (d11, _, inputs) = items_of(&db, now);
    assert_eq!(d11.state, State::InsufficientEvidence, "{}", d11.summary);
    assert!(
        d11.summary.starts_with(
            "Some of the fill level or write readings of the Fixture TLC SSD 2TB drive (C:) could not be read"
        ),
        "{}",
        d11.summary
    );
    assert!(!d11.summary.contains("was recorded"), "{}", d11.summary);
    assert!(
        d11.missing.iter().any(|m| m
            .contains("disk.fill: the rollup of the day of 2026-10-01T00:00:00Z does not decode")),
        "{:?}",
        d11.missing
    );
    let line = inputs
        .lines()
        .find(|l| {
            l.trim_start()
                .starts_with("drives with a stored write rate:")
        })
        .unwrap_or_default();
    assert!(
        line.contains("864000 s not read, left out (disk.fill: "),
        "{line}"
    );
}

/// Item 557 (BC-977): D17's newest free space reading lies in a stored block that does not decode: the free space is
/// not known, and D17 says that the reading could not be read. Before, the drive was passed without a reading, and D17
/// said that Perfy had no reading of the drive's free space in the last 24 hours.
#[test]
fn d17_takes_a_free_space_block_that_does_not_decode_as_not_read() {
    let dir = TestDir::new("advice-drive-free-block");
    let (db, now) = rolled_up(&dir);
    let (_, d17, _) = items_of(&db, now);
    assert!(d17.summary.contains("has 50.0 GB free"), "{}", d17.summary);
    let free = StoreView::open(&db)
        .expect("view")
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "disk.free")
        .expect("free");
    spoil_rows(
        &db,
        "raw_chunk",
        "SELECT id, data FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
        (i64::from(free.id.0), (DAY0 + 13 * DAY_S) * 1_000_000),
    );
    let (_, d17, inputs) = items_of(&db, now);
    assert!(
        d17.summary
            .contains("Perfy could not read the newest reading of the drive's free space"),
        "{}",
        d17.summary
    );
    assert!(
        d17.missing
            .iter()
            .any(|m| m.contains("disk.free: the block of 2026-10-14T00:00:00Z does not decode")),
        "{:?}",
        d17.missing
    );
    // Review 585-correctness-1: the block's time within the 24 h where its group's ticks row holds ticks, each tick
    // holding the query's gap join (150 s for the minute group) after it: the fill reading's tick at 12:00 (150 s) and
    // the free space's ticks from 20:00 to midnight (14,400 s). Before, the block's whole part of the 24 h, 43,200 s.
    assert!(
        inputs.contains(
            "(free space of the disks over the last 24 h): 0 drives; 14550 s not read, left out"
        ),
        "{inputs}"
    );
}

/// Review 557-tests-1 (BC-977): the drive's latest level is the median of its newest readings of the 24 h before the
/// evaluation time. With the block of its newest reading (95 % on day 13 at 03:00) not decoding, an older reading
/// read (50 % on day 12 at noon) is not taken for the level: none is passed, the block is named, and D11 does not
/// judge the drive fine below the threshold at that older level. Without the check, D11 said Ok at 50 %.
#[test]
fn d11_takes_no_latest_level_from_before_a_newer_fill_block_that_does_not_decode() {
    let dir = TestDir::new("advice-drive-latest-block");
    let mut f = Fixture::new(&dir, "nvme", true);
    for n in 0..13 {
        f.day(n, Some(0.5), 2, 300.0);
    }
    f.fill_at(DAY0 + 13 * DAY_S + 3 * 3600, 0.95);
    let sealed = Timestamp::from_secs(DAY0 + 14 * DAY_S + 12 * 3600);
    f.w.stage().expect("stage");
    f.w.run_daily(sealed, &perfy_store::jobs::JobPolicy::default())
        .expect("daily job");
    f.w.seal_due(sealed).expect("seal");
    f.w.stage().expect("stage");
    drop(f.w);
    let db = dir.join("perfy.db");
    let at = Timestamp::from_secs(DAY0 + 13 * DAY_S + 6 * 3600);
    let read = |db: &std::path::Path| {
        let view = StoreView::open(db).expect("view");
        let entries = view.series().expect("catalogue");
        drive_writes(&view, &entries, None, at).expect("read")
    };
    let intact = read(&db).drives[0].latest_fill.expect("a level");
    assert!((intact.fill - 0.95).abs() < 1e-3, "{intact:?}");
    let fill = StoreView::open(&db)
        .expect("view")
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "disk.fill")
        .expect("fill");
    spoil_rows(
        &db,
        "raw_chunk",
        "SELECT id, data FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
        (i64::from(fill.id.0), (DAY0 + 13 * DAY_S) * 1_000_000),
    );
    let spoiled = read(&db);
    assert_eq!(spoiled.drives[0].latest_fill, None);
    assert!(
        spoiled.unread.entries().iter().any(|n| n
            .cause
            .starts_with("disk.fill: the block of 2026-10-14T00:00:00Z does not decode")),
        "{:?}",
        spoiled.unread
    );
    let view = StoreView::open(&db).expect("view");
    let e = crate::advice_cmd::evaluate(&view, at).expect("evaluate");
    let d11 = e.day0.item(RuleId::D11, Check::DayZero).expect("D11");
    assert_ne!(d11.state, State::Ok, "{}", d11.summary);
}

/// Item 557 (BC-977): D11 reads each day's long writes as a per-minute envelope, from the minute rollups. With the four
/// full days' `disk.write.bytes` rollups spoiled, their minutes are not read, never minutes without a long write: D11
/// does not judge the drive and names the series. Before, it said that the drive "had no long write ... on the full
/// days to compare".
#[test]
fn d11_takes_write_rollups_that_do_not_decode_as_not_read() {
    let dir = TestDir::new("advice-drive-write-rollups");
    let (db, now) = rolled_up(&dir);
    let writes = StoreView::open(&db)
        .expect("view")
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "disk.write.bytes")
        .expect("writes");
    spoil_rows(
        &db,
        "rollup",
        "SELECT id, data FROM rollup WHERE series = ?1 AND day >= ?2",
        (i64::from(writes.id.0), (DAY0 + 10 * DAY_S) * 1_000_000),
    );
    let (d11, _, _) = items_of(&db, now);
    assert_eq!(d11.state, State::InsufficientEvidence, "{}", d11.summary);
    assert!(
        !d11.summary.contains("had no long write"),
        "{}",
        d11.summary
    );
    assert!(
        d11.missing
            .iter()
            .any(|m| m.starts_with("telemetry disk.write.bytes of Fixture TLC SSD 2TB: 96 h of readings could not be read (disk.write.bytes: the rollup of the day of")),
        "{:?}",
        d11.missing
    );
}

/// Review 558-tests-1 (BC-3443, BC-3549): D11's and D17's optional reads that fail whole (the fault battery's injected
/// error, `advice_cmd::FAILING_READS`) reach their rules through `evaluate`: each rule names the error among its
/// missing inputs and says that the readings could not be read ("the read of the stored data failed"), never that no fill level is
/// stored or that the free space was not recorded; the Inputs paragraph names the error.
#[test]
fn d11_and_d17_read_errors_reach_their_rules_through_the_evaluation() {
    let dir = TestDir::new("advice-drive-read-errors");
    let (db, now) = rolled_up(&dir);
    for (read, rule, never) in [
        ("drive_writes", RuleId::D11, "is stored"),
        (
            "drive_free",
            RuleId::D17,
            "not recorded in the last 24 hours",
        ),
    ] {
        crate::advice_cmd::FAILING_READS.set(vec![read]);
        let view = StoreView::open(&db).expect("view");
        let e = crate::advice_cmd::evaluate(&view, now).expect("evaluate");
        crate::advice_cmd::FAILING_READS.set(Vec::new());
        let item = e.day0.item(rule, Check::DayZero).expect("item");
        let error = format!("{read}: injected read error");
        assert!(
            item.missing.iter().any(|m| m.contains(&error)),
            "{read}: {:?}",
            item.missing
        );
        assert!(
            item.summary
                .contains("(the read of the stored data failed)")
                && !item.summary.contains(never),
            "{read}: {}",
            item.summary
        );
        assert!(e.inputs.contains(&error), "{read}: {}", e.inputs);
    }
}
