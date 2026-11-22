// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::LatestFill;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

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

/// The stored fill of the Windows disk: its latest level `fill` at 11:58 UTC.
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
            },
            DriveWrites {
                model: "Fixture HDD 6TB".to_owned(),
                days: Vec::new(),
                latest_fill: Some(LatestFill {
                    at: Timestamp::from_secs(NOW - 120),
                    fill: 0.99,
                }),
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

/// G-13: the share is information with Microsoft's figures for updates, since Microsoft documents GB and Perfy stores
/// no size; the note says where Windows shows the free space and frees some.
#[test]
fn the_windows_drive_fill_is_information_with_microsofts_figures() {
    let item = eval(&inventory("C:"), &telemetry(Some(0.87)));
    assert_eq!(
        (item.state, item.severity),
        (State::Ok, crate::advice::Severity::Info)
    );
    assert_eq!(
        item.summary,
        "The Windows drive (C:) is 87 % full at the latest readings (the median of the 15 min to 2026-10-04 11:58 \
         UTC): Windows needs free space on its drive to install updates, typically 2 GB to 3 GB or more for a \
         monthly quality update and 6 GB to 11 GB or more for a feature update, as Microsoft gives them. Perfy \
         records how full the drive is, not its size, so it cannot tell whether that much is free."
    );
    assert_eq!(item.notes, [STORAGE_NOTE]);
    assert!(item.actions.is_empty() && item.ceiling.is_none());
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    plain(&item);
}

/// A disk with several letters: the share is of all of them, and the text says so.
#[test]
fn a_windows_disk_with_several_drives_names_them_all() {
    let item = eval(&inventory("C: E:"), &telemetry(Some(0.5)));
    assert!(
        item.summary.starts_with(
            "The disk that holds Windows is 50 % full across its drives C: and E: at the latest"
        ),
        "{}",
        item.summary
    );
    plain(&item);
}

/// No duplicated step: when the SSD fill level item advises freeing space on this drive, the note points to it.
#[test]
fn the_note_points_to_the_ssd_fill_level_step_on_the_same_drive() {
    let mut d11 = Item::new(RuleId::D11, Check::DayZero, State::Advised, "");
    d11.actions.push(
        "Free space on the Fixture NVMe 2TB drive (C:) until it is at most 64 % full, the level at which its long \
         writes were fast: delete what you no longer need."
            .to_owned(),
    );
    let item = d17(Inv(Some(&inventory("C:"))), &telemetry(Some(0.9)), &[d11]);
    assert_eq!(
        item.notes,
        ["SSD fill level advises freeing space on this drive."]
    );
}

/// The inputs it needs, each named when missing: the Windows disk, its model, one disk of that model, a usable latest
/// level of the last 24 h (AGENTS.md §15: NaN, infinities, negative and above 1 are no reading).
#[test]
fn missing_or_absurd_inputs_give_insufficient_evidence() {
    let none = eval(
        &snap(&[("disk.0.model", "Fixture NVMe 2TB")]),
        &telemetry(Some(0.5)),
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
        eval(&two, &telemetry(Some(0.5))).state,
        State::InsufficientEvidence
    );
    let both = snap(&[
        ("disk.0.model", "A"),
        ("disk.0.system", "yes"),
        ("disk.1.model", "B"),
        ("disk.1.system", "yes"),
    ]);
    assert_eq!(
        eval(&both, &telemetry(Some(0.5))).state,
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
                .any(|m| m.starts_with("telemetry disk.fill of Fixture NVMe 2TB")),
            "{:?}",
            item.missing
        );
    }
    let no_inventory = d17(Inv(None), &telemetry(Some(0.5)), &[]);
    assert_eq!(no_inventory.state, State::InsufficientEvidence);
}
