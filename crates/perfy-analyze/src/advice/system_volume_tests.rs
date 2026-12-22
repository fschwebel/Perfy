// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::LatestFill;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const GB: f64 = 1e9;

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

/// The Windows disk (C:, or the letters given) and a second disk.
fn inventory(volumes: &str) -> Snapshot {
    snap(&[
        ("disk.count", "2"),
        ("disk.0.model", "Fixture NVMe 2TB"),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", volumes),
        ("disk.0.system", "yes"),
        ("disk.1.model", "Fixture HDD 6TB"),
        ("disk.1.class", "hdd"),
        ("disk.1.volumes", "D:"),
    ])
}

/// The stored fill of the Windows disk: its latest level `fill` at 11:58 UTC; no free space reading.
fn telemetry(fill: Option<f64>) -> Telemetry {
    Telemetry {
        drive_writes: vec![
            DriveWrites {
                model: "Fixture NVMe 2TB".to_owned(),
                days: Vec::new(),
                latest_fill: fill.map(|f| LatestFill {
                    at: Timestamp::from_secs(NOW - 120),
                    fill: f,
                }),
                not_read: Vec::new(),
            },
            DriveWrites {
                model: "Fixture HDD 6TB".to_owned(),
                days: Vec::new(),
                latest_fill: Some(LatestFill {
                    at: Timestamp::from_secs(NOW - 120),
                    fill: 0.99,
                }),
                not_read: Vec::new(),
            },
        ],
        ..Telemetry::default()
    }
}

/// The free space of the Windows disk at 11:58 UTC (item 419), and the second disk's, which is nearly full.
fn free(bytes: f64) -> Telemetry {
    Telemetry {
        drive_free: vec![
            DriveFree {
                model: "Fixture NVMe 2TB".to_owned(),
                at: Timestamp::from_secs(NOW - 120),
                bytes,
            },
            DriveFree {
                model: "Fixture HDD 6TB".to_owned(),
                at: Timestamp::from_secs(NOW - 120),
                bytes: 0.5 * GB,
            },
        ],
        ..Telemetry::default()
    }
}

fn eval(inv: &Snapshot, t: &Telemetry) -> Item {
    d17(Inv(Some(inv)), t, &[])
}

fn plain(item: &Item) {
    for t in item.user_texts() {
        assert_eq!(
            super::super::words::problems(t),
            Vec::<String>::new(),
            "{t}"
        );
    }
}

/// Item 419: below the 11 GB of a feature update (Microsoft's upper end), the Windows drive is advised (Info) with
/// Microsoft's steps, the amount to free rounded up, and the note on reserved storage. Fails on the former code, where
/// the item was information in every case (no free space was read).
#[test]
fn below_what_a_feature_update_needs_the_drive_is_advised() {
    let item = eval(&inventory("C:"), &free(7.44 * GB));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert_eq!(
        item.summary,
        "The Windows drive (C:) has 7.4 GB free at the latest readings (the median of the 15 min to 2026-10-04 11:58 \
         UTC): Windows needs free space on its drive to install updates, typically 2 GB to 3 GB or more for a \
         monthly quality update and 6 GB to 11 GB or more for a feature update, as Microsoft gives them, so a \
         feature update can need more than is free."
    );
    assert_eq!(
        item.actions,
        [
            "Free at least 3.6 GB on the Windows drive (C:) for a feature update: in Settings, System, Storage, select \
             Cleanup recommendations, review the suggested files and select Clean up.",
            STORAGE_SENSE_STEP,
        ]
    );
    assert_eq!(item.notes, [RESERVED_NOTE]);
    assert!(item.ceiling.is_none());
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    assert_eq!(
        item.evidence.last().map(|e| e.value.as_str()),
        Some("7.4 GB (the median of the 15 min to 2026-10-04 11:58 UTC)")
    );
    plain(&item);
}

/// Item 419: below the 3 GB of a monthly quality update, the item is a Warning whose step names both amounts.
#[test]
fn below_what_a_monthly_update_needs_the_drive_is_a_warning() {
    let item = eval(&inventory("C:"), &free(1.84 * GB));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    assert!(
        item.summary
            .ends_with("so even a monthly update can need more than is free."),
        "{}",
        item.summary
    );
    assert_eq!(
        item.actions[0],
        "Free at least 1.2 GB on the Windows drive (C:) for the monthly updates, and 9.2 GB in all for a feature \
         update: in Settings, System, Storage, select Cleanup recommendations, review the suggested files and select \
         Clean up."
    );
    plain(&item);
    // Below 1 GB the amounts are in MB, the free space rounded down and the amount to free rounded up.
    let nearly_full = eval(&inventory("C:"), &free(0.4005 * GB));
    assert!(
        nearly_full
            .summary
            .starts_with("The Windows drive (C:) has 400 MB free"),
        "{}",
        nearly_full.summary
    );
    assert!(
        nearly_full.actions[0].starts_with(
            "Free at least 2.6 GB on the Windows drive (C:) for the monthly updates, and 10.6 GB in all"
        ),
        "{}",
        nearly_full.actions[0]
    );
    let close = eval(&inventory("C:"), &free(2.5 * GB));
    assert!(
        close.actions[0].starts_with(
            "Free at least 500 MB on the Windows drive (C:) for the monthly updates, and 8.5 GB in all"
        ),
        "{}",
        close.actions[0]
    );
}

/// Item 419: from 11 GB the drive has what Microsoft gives for both kinds of update: ok, with where Windows shows the
/// free space. The thresholds are Microsoft's upper ends, in GB of 10^9 bytes: 3 GB is no longer below a monthly
/// update's need, 11 GB no longer below a feature update's.
#[test]
fn from_what_a_feature_update_needs_the_drive_is_ok() {
    let item = eval(&inventory("C:"), &free(412.7 * GB));
    assert_eq!((item.state, item.severity), (State::Ok, Severity::Info));
    assert_eq!(
        item.summary,
        "The Windows drive (C:) has 412 GB free at the latest readings (the median of the 15 min to 2026-10-04 11:58 \
         UTC): Windows needs free space on its drive to install updates, typically 2 GB to 3 GB or more for a monthly \
         quality update and 6 GB to 11 GB or more for a feature update, as Microsoft gives them, so updates have \
         room."
    );
    assert_eq!(item.notes, [STORAGE_NOTE]);
    assert!(item.actions.is_empty());
    plain(&item);
    let at = |b: f64| {
        let i = eval(&inventory("C:"), &free(b));
        (i.state, i.severity)
    };
    assert_eq!(at(FEATURE_UPDATE_BYTES), (State::Ok, Severity::Info));
    assert_eq!(
        at(FEATURE_UPDATE_BYTES - 1.0),
        (State::Advised, Severity::Info)
    );
    assert_eq!(at(QUALITY_UPDATE_BYTES), (State::Advised, Severity::Info));
    assert_eq!(
        at(QUALITY_UPDATE_BYTES - 1.0),
        (State::Advised, Severity::Warning)
    );
    assert_eq!(at(0.0), (State::Advised, Severity::Warning));
}

/// Item 419: with several letters on the Windows disk the free space is theirs together, so the Windows drive has at
/// most that much: a shortage is advised (certain), enough space is information (Perfy cannot tell how much is on the
/// Windows drive).
#[test]
fn a_windows_disk_with_several_drives_is_judged_only_when_it_is_short() {
    let short = eval(&inventory("C: E:"), &free(5.0 * GB));
    assert_eq!(short.state, State::Advised);
    assert!(
        short.summary.starts_with(
            "The disk that holds Windows has 5.0 GB free across its drives C: and E: at the latest readings"
        ),
        "{}",
        short.summary
    );
    assert!(
        short
            .summary
            .ends_with("so a feature update can need more than is free on the Windows drive, which has at most that much."),
        "{}",
        short.summary
    );
    assert!(
        short.actions[0]
            .starts_with("Free at least 6.0 GB on the Windows drive for a feature update"),
        "{}",
        short.actions[0]
    );
    plain(&short);
    let roomy = eval(&inventory("C: E:"), &free(300.0 * GB));
    assert_eq!(roomy.state, State::Ok);
    assert!(
        roomy.summary.ends_with(
            "Perfy records the free space of the whole disk, not of each drive, so it cannot tell how much of it is on \
             the Windows drive."
        ),
        "{}",
        roomy.summary
    );
    assert!(roomy.actions.is_empty());
    plain(&roomy);
    // No letter recorded: the same as several.
    let unknown = eval(
        &snap(&[
            ("disk.0.model", "Fixture NVMe 2TB"),
            ("disk.0.system", "yes"),
        ]),
        &free(300.0 * GB),
    );
    assert_eq!(unknown.state, State::Ok);
    assert!(
        unknown
            .summary
            .starts_with("The disk that holds Windows has 300 GB free at")
    );
}

/// No duplicated step (BC-3172): when the SSD fill level item advises freeing space on this drive, D17 states its
/// reading as information and points to that item, whether or not the drive is short.
#[test]
fn the_ssd_fill_level_step_on_the_same_drive_is_not_repeated() {
    let mut d11 = Item::new(RuleId::D11, Check::DayZero, State::Advised, "");
    d11.actions.push(
        "Free space on the Fixture NVMe 2TB drive (C:) until it is at most 64 % full, the level at which its long \
         writes were fast: delete what you no longer need."
            .to_owned(),
    );
    let short = d17(Inv(Some(&inventory("C:"))), &free(5.0 * GB), &[d11.clone()]);
    assert_eq!(short.state, State::Ok);
    assert!(short.actions.is_empty());
    assert_eq!(
        short.notes,
        [
            "SSD fill level advises freeing space on this drive.",
            RESERVED_NOTE
        ]
    );
    plain(&short);
    let roomy = d17(
        Inv(Some(&inventory("C:"))),
        &free(50.0 * GB),
        &[d11.clone()],
    );
    assert_eq!(
        roomy.notes,
        ["SSD fill level advises freeing space on this drive."]
    );
    // Item 410's case, from the fill level alone.
    let item = d17(Inv(Some(&inventory("C:"))), &telemetry(Some(0.9)), &[d11]);
    assert_eq!(
        item.notes,
        ["SSD fill level advises freeing space on this drive."]
    );
}

/// Follow the advice: once the drive has the 11 GB a feature update needs, the item is ok, and no other free space
/// reading of another disk changes it.
#[test]
fn freeing_the_space_clears_the_item() {
    let before = eval(&inventory("C:"), &free(2.0 * GB));
    assert_eq!(before.state, State::Advised);
    let after = eval(&inventory("C:"), &free(2.0 * GB + 9.0 * GB));
    assert_eq!(after.state, State::Ok, "{}", after.summary);
}

/// A store from before item 419 (no free space reading): the fill level stated as information, as item 410 did, with
/// the free space named as missing.
#[test]
fn without_a_free_space_reading_the_fill_level_is_information() {
    let item = eval(&inventory("C:"), &telemetry(Some(0.87)));
    assert_eq!((item.state, item.severity), (State::Ok, Severity::Info));
    assert_eq!(
        item.summary,
        "The Windows drive (C:) is 87 % full at the latest readings (the median of the 15 min to 2026-10-04 11:58 \
         UTC): Windows needs free space on its drive to install updates, typically 2 GB to 3 GB or more for a \
         monthly quality update and 6 GB to 11 GB or more for a feature update, as Microsoft gives them. Perfy has \
         no reading of the drive's free space in the last 24 hours, so it cannot tell whether that much is free."
    );
    assert_eq!(item.notes, [STORAGE_NOTE]);
    assert_eq!(
        item.missing,
        [
            "telemetry disk.free of Fixture NVMe 2TB in the last 24 h (the free space of the disk that holds Windows)"
        ]
    );
    assert!(item.actions.is_empty() && item.ceiling.is_none());
    plain(&item);
    // A disk with several letters: the share is of all of them, and the text says so.
    let several = eval(&inventory("C: E:"), &telemetry(Some(0.5)));
    assert!(
        several.summary.starts_with(
            "The disk that holds Windows is 50 % full across its drives C: and E: at the latest"
        ),
        "{}",
        several.summary
    );
    plain(&several);
}

/// The inputs it needs, each named when missing: the Windows disk, its model, one disk of that model, a usable free
/// space or fill level of the last 24 h (AGENTS.md §15: NaN, infinities, negative and above 2^60 bytes are no free
/// space; NaN, infinities, negative and above 1 are no fill level). An absurd free space never fires the item.
#[test]
fn missing_or_absurd_inputs_give_insufficient_evidence() {
    let none = eval(
        &snap(&[("disk.0.model", "Fixture NVMe 2TB")]),
        &free(5.0 * GB),
    );
    assert_eq!(none.state, State::InsufficientEvidence);
    assert_eq!(
        none.missing,
        ["inventory disk.<i>.system (the disk that holds Windows)"]
    );
    let two = snap(&[
        ("disk.0.model", "Fixture NVMe 2TB"),
        ("disk.0.system", "yes"),
        ("disk.1.model", "Fixture NVMe 2TB"),
    ]);
    assert_eq!(
        eval(&two, &free(5.0 * GB)).state,
        State::InsufficientEvidence
    );
    // Two stored disks of the Windows disk's model.
    let mut doubled = free(5.0 * GB);
    doubled.drive_free.push(DriveFree {
        model: "Fixture NVMe 2TB".to_owned(),
        at: Timestamp::from_secs(NOW - 60),
        bytes: 900.0 * GB,
    });
    assert_eq!(
        eval(&inventory("C:"), &doubled).state,
        State::InsufficientEvidence
    );
    let both = snap(&[
        ("disk.0.model", "A"),
        ("disk.0.system", "yes"),
        ("disk.1.model", "B"),
        ("disk.1.system", "yes"),
    ]);
    assert_eq!(
        eval(&both, &free(5.0 * GB)).state,
        State::InsufficientEvidence
    );
    for fill in [
        None,
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(-0.1),
        Some(2.0),
        Some(1e300),
    ] {
        let item = eval(&inventory("C:"), &telemetry(fill));
        assert_eq!(item.state, State::InsufficientEvidence, "{fill:?}");
        assert!(!item.concludes());
        assert!(
            item.missing
                .iter()
                .any(|m| m.starts_with("telemetry disk.free of Fixture NVMe 2TB")),
            "{:?}",
            item.missing
        );
    }
    for bytes in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        2e18,
        f64::MAX,
    ] {
        let item = eval(&inventory("C:"), &free(bytes));
        assert_eq!(item.state, State::InsufficientEvidence, "{bytes}");
        assert!(!item.state.fires());
        // With a fill level, the absurd free space is left out and the fill level stated.
        let mut t = telemetry(Some(0.4));
        t.drive_free = free(bytes).drive_free;
        let with_fill = eval(&inventory("C:"), &t);
        assert_eq!(with_fill.state, State::Ok, "{bytes}");
        assert!(with_fill.actions.is_empty());
    }
    let no_inventory = d17(Inv(None), &free(5.0 * GB), &[]);
    assert_eq!(no_inventory.state, State::InsufficientEvidence);
}

/// The amounts in words: the free space rounded down (the drive has at least that much), an amount to free rounded
/// up (at least that much frees enough), MB below 1 GB, one decimal below 100 GB, whole GB above.
#[test]
fn amounts_round_toward_what_stays_true() {
    assert_eq!(free_text(2.96 * GB), "2.9 GB");
    assert_eq!(to_free_text(0.04 * GB + 1.0), "41 MB");
    assert_eq!(to_free_text(3.61 * GB), "3.7 GB");
    assert_eq!(free_text(0.0), "0 MB");
    assert_eq!(free_text(999_999_999.0), "999 MB");
    assert_eq!(free_text(99.99 * GB), "99.9 GB");
    assert_eq!(free_text(1840.2 * GB), "1840 GB");
    assert_eq!(to_free_text(10.000_000_1 * GB), "10.1 GB");
}

/// The entry of a series of the Windows disk whose newest readings could not be read (item 557).
fn not_read(metric: &str) -> crate::advice::inputs::NotRead {
    crate::advice::inputs::NotRead {
        metric: metric.to_owned(),
        entity: "Fixture NVMe 2TB".to_owned(),
        seconds: 14_400,
        cause: format!(
            "{metric}: the block of 2026-10-04T08:00:00Z does not decode (bad checksum)"
        ),
        oldest: false,
    }
}

/// Item 557 (BC-977, BC-3443): a free space reading of the last 24 h that could not be read (a stored block that does
/// not decode) is not known, never "not recorded": D17 says so and names the series. Before, the read passed no drive,
/// and D17 said that the free space was not recorded in the last 24 hours.
#[test]
fn a_free_space_reading_that_could_not_be_read_is_never_one_not_recorded() {
    let mut t = Telemetry::default();
    t.not_read.push(not_read("disk.free"));
    let item = eval(&inventory("C:"), &t);
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(
        item.summary,
        "The newest reading of the free space on the disk that holds Windows could not be read (the stored data is \
         damaged), so whether updates have room is not known."
    );
    assert_eq!(item.missing, [not_read("disk.free").missing()]);
    plain(&item);
    // With the fill level read, the information names the free space reading as not read.
    let mut t = telemetry(Some(0.87));
    t.not_read.push(not_read("disk.free"));
    let item = eval(&inventory("C:"), &t);
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary.ends_with(
            "Perfy could not read the newest reading of the drive's free space (the stored data is damaged), so it \
             cannot tell whether that much is free."
        ),
        "{}",
        item.summary
    );
    plain(&item);
    // A fill level not read either is named too.
    let mut t = Telemetry::default();
    t.not_read.push(not_read("disk.free"));
    t.not_read.push(not_read("disk.fill"));
    let item = eval(&inventory("C:"), &t);
    assert_eq!(
        item.missing,
        [
            not_read("disk.free").missing(),
            not_read("disk.fill").missing()
        ]
    );
}

/// Item 558 (BC-3443): a read of the disks' free space that failed whole passes no disk; D17 says that the reading
/// could not be read because the read failed, never that the free space was not recorded in the last 24 hours.
#[test]
fn a_read_error_of_the_free_space_is_no_reading_that_is_not_recorded() {
    let failed =
        crate::advice::inputs::NotRead::read_error("disk.free", "", "read: disk I/O error");
    let mut t = Telemetry::default();
    t.not_read.push(failed.clone());
    let item = eval(&inventory("C:"), &t);
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(
        item.summary,
        "The newest reading of the free space on the disk that holds Windows could not be read (the read of the \
         stored data failed), so whether updates have room is not known."
    );
    assert_eq!(item.missing, [failed.missing()]);
    plain(&item);
    // With the fill level read, the information names the free space reading as not read.
    let mut t = telemetry(Some(0.87));
    t.not_read.push(failed);
    let item = eval(&inventory("C:"), &t);
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary.ends_with(
            "Perfy could not read the newest reading of the drive's free space (the read of the stored data failed), \
             so it cannot tell whether that much is free."
        ),
        "{}",
        item.summary
    );
    plain(&item);
}
