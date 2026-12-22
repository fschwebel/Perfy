//! D11 SSD fill level: unit tests over constructed drive histories (SSD-FILL).
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::DiskSummary;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-01T00:00:00Z, a UTC midnight.
const DAY0: i64 = 1_790_812_800;
const MODEL: &str = "Fixture QLC SSD 2TB";

fn day(n: i64) -> Timestamp {
    Timestamp::from_secs(DAY0 + n * 86_400)
}

/// One disk `disk.0` of `model` with `class`, on `volumes`, and the NAND type when given.
fn inventory(model: &str, class: &str, volumes: Option<&str>, nand: Option<&str>) -> Snapshot {
    let mut pairs = vec![
        ("disk.count".to_owned(), "1".to_owned()),
        ("disk.0.model".to_owned(), model.to_owned()),
        ("disk.0.class".to_owned(), class.to_owned()),
    ];
    if let Some(v) = volumes {
        pairs.push(("disk.0.volumes".to_owned(), v.to_owned()));
    }
    if let Some(n) = nand {
        pairs.push(("disk.0.nand".to_owned(), n.to_owned()));
    }
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(day(20), items).expect("snapshot")
}

/// A day at `fill` with `minutes` long-write minutes at `mb_s` MB/s.
/// A latest level of `fill` whose newest reading is at 12:00 UTC on day 13 (the newest day of the fixtures).
fn latest(fill: f64) -> Option<crate::advice::inputs::LatestFill> {
    Some(crate::advice::inputs::LatestFill {
        at: Timestamp::from_secs(DAY0 + 13 * 86_400 + 12 * 3600),
        fill,
    })
}

fn d(n: i64, fill: f64, minutes: usize, mb_s: f64) -> DriveDay {
    DriveDay {
        day: day(n),
        fill: Some(fill),
        long_write_rates: vec![mb_s * 1e6; minutes],
    }
}

/// A drive filling from 60 % to 64 % over ten days with long writes at `before` MB/s, then four days at 80 % to
/// 85 % with long writes at `after` MB/s.
fn filling(before: f64, after: f64) -> Vec<DriveDay> {
    let mut days: Vec<DriveDay> = (0..10)
        .map(|n| d(n, 0.60 + 0.004 * n as f64, 3, before))
        .collect();
    for (n, fill) in [(10, 0.80), (11, 0.82), (12, 0.84), (13, 0.85)] {
        days.push(d(n, fill, 4, after));
    }
    days
}

fn telemetry(days: Vec<DriveDay>) -> Telemetry {
    Telemetry {
        drive_writes: vec![DriveWrites {
            model: MODEL.to_owned(),
            days,
            latest_fill: None,
            not_read: Vec::new(),
        }],
        ..Telemetry::default()
    }
}

fn run(inv: &Snapshot, t: &Telemetry) -> Item {
    d11(Inv(Some(inv)), t)
}

/// The summary as `evaluate` gives it: with the certainty sentence of writing rule d (#42) last.
fn full(item: &Item) -> String {
    match item.certainty() {
        Some(c) => format!("{} {c}", item.summary),
        None => item.summary.clone(),
    }
}

fn ssd() -> Snapshot {
    inventory(MODEL, "nvme", Some("D:"), None)
}

fn assert_plain(item: &Item) {
    for text in item.user_texts() {
        let p = words::problems(text);
        assert!(p.is_empty(), "{p:?} in {text:?}");
    }
}

#[test]
fn a_drive_that_filled_up_and_wrote_slower_is_advised_with_both_speeds_and_fill_levels() {
    let item = run(&ssd(), &telemetry(filling(480.0, 120.0)));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    for part in [
        "The Fixture QLC SSD 2TB drive (D:) is 85 % full",
        // Item 383 (T2-29): what a long write is, and the minutes as a total.
        "its long writes (50 MB/s or more for at least 2 min) ran at a median of 120 MB/s over 16 min in total on \
         4 days at 80 % to 85 % full",
        "480 MB/s over 30 min in total on 10 days at 60 % to 64 % full",
        // Item 383 (T2-28): most SSDs, reads included, and what the confidence rests on.
        "most SSDs write fast into a cache kept in their free space",
        "short writes and reads are not affected",
        "Confidence medium: the fill level and the write speed of each drive are recorded every minute, but",
    ] {
        assert!(full(&item).contains(part), "{part:?} in {}", full(&item));
    }
    // Item 383 (T2-30): the drive is named, and freed down to the level at which its long writes were fast.
    assert_eq!(
        item.actions[0],
        "Free space on the Fixture QLC SSD 2TB drive (D:) until it is at most 64 % full, the level at which its \
         long writes were fast: delete what you no longer need, empty the Recycle Bin, or move large files (games, \
         videos, archives) to another drive."
    );
    // Item 410 (BC-3148): the ceiling says what kind of figure it is, an upper bound from the speed measured here.
    assert_eq!(
        item.ceiling.as_deref(),
        Some(
            "Long writes at most as fast as they were when the drive was emptier, an upper bound measured on this \
             PC; reads do not change."
        )
    );
    assert!(item.missing.is_empty(), "{:?}", item.missing);
    assert_plain(&item);
}

#[test]
fn a_full_drive_whose_long_writes_kept_their_speed_is_ok() {
    let item = run(&ssd(), &telemetry(filling(480.0, 450.0)));
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(
        item.summary.contains("kept their speed"),
        "{}",
        item.summary
    );
    assert!(item.actions.is_empty());
    assert_plain(&item);
}

#[test]
fn a_hard_disk_is_left_out_even_when_it_wrote_slower() {
    let inv = inventory(MODEL, "hdd", Some("D:"), None);
    let item = run(&inv, &telemetry(filling(200.0, 60.0)));
    assert_eq!(item.state, State::NotApplicable, "{}", item.summary);
    assert!(!item.state.fires());
}

#[test]
fn without_stored_writes_or_fill_levels_nothing_is_concluded() {
    let none = run(&ssd(), &Telemetry::default());
    assert_eq!(none.state, State::InsufficientEvidence);
    assert_eq!(none.confidence, None);
    assert!(
        none.missing[0].contains("disk.write.bytes"),
        "{:?}",
        none.missing
    );

    let mut days = filling(480.0, 120.0);
    for day in &mut days {
        day.fill = None;
    }
    let no_fill = run(&ssd(), &telemetry(days));
    assert_eq!(no_fill.state, State::InsufficientEvidence);
    assert!(
        no_fill.missing.iter().any(|m| m.contains("disk.fill")),
        "{:?}",
        no_fill.missing
    );
    assert_plain(&no_fill);
}

#[test]
fn without_the_inventory_an_nvme_drive_is_still_known_as_an_ssd() {
    let mut t = telemetry(filling(480.0, 120.0));
    t.disks.push(DiskSummary {
        model: MODEL.to_owned(),
        protocol: DiskProtocol::Nvme,
        crc_errors: None,
    });
    let item = d11(Inv(None), &t);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.summary.contains("The Fixture QLC SSD 2TB drive is"),
        "{}",
        item.summary
    );
    let unknown = d11(Inv(None), &telemetry(filling(480.0, 120.0)));
    assert_eq!(unknown.state, State::InsufficientEvidence);
}

#[test]
fn a_one_off_fill_is_not_judged() {
    let mut days: Vec<DriveDay> = (0..10).map(|n| d(n, 0.60, 3, 480.0)).collect();
    days.push(d(10, 0.85, 8, 120.0));
    days.push(d(11, 0.86, 8, 120.0));
    let item = run(&ssd(), &telemetry(days));
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(item.summary.contains("only on 2 days"), "{}", item.summary);

    // Back below the threshold after the copy was moved: nothing to report either.
    let mut moved = filling(480.0, 120.0);
    moved.push(d(14, 0.62, 0, 0.0));
    assert_eq!(run(&ssd(), &telemetry(moved)).state, State::Ok);
}

/// 432 (BC-3236): a drive read on one day, full on it, is not "a one-off": a fill that has just begun looks the same.
/// The former code answered "is 94 % full, but only on 1 day so far" and Ok.
#[test]
fn a_drive_observed_on_one_day_waits_instead_of_being_called_a_one_off() {
    let item = run(&ssd(), &telemetry(vec![d(0, 0.94, 8, 120.0)]));
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.confidence.is_none() && !item.concludes());
    assert_eq!(
        item.summary,
        "The Fixture QLC SSD 2TB drive (D:) is 94 % full on 2026-10-01, but it was observed on 1 day only, too few \
         to tell a one-off fill from a lasting one: the slowdown of a nearly full SSD cannot be judged yet."
    );
    assert_eq!(
        item.missing,
        ["waiting for data: 1 day of fill readings of Fixture QLC SSD 2TB (at least 7 days)"]
    );
    assert_plain(&item);
}

/// 432: the minimum is 7 observed days; a real one-off (many observed days, full on one) is as before.
#[test]
fn a_one_off_needs_seven_observed_days_and_is_unchanged_from_there() {
    let observed = |n: i64| {
        let mut days: Vec<DriveDay> = (0..n - 1).map(|i| d(i, 0.60, 3, 480.0)).collect();
        days.push(d(n - 1, 0.94, 8, 120.0));
        run(&ssd(), &telemetry(days))
    };
    let six = observed(6);
    assert_eq!(six.state, State::InsufficientEvidence, "{}", six.summary);
    assert!(
        six.summary.contains("observed on 6 days only"),
        "{}",
        six.summary
    );
    let seven = observed(7);
    assert_eq!(seven.state, State::Ok, "{}", seven.summary);
    assert!(
        seven
            .summary
            .contains("is 94 % full on 2026-10-07, but only on 1 day so far"),
        "{}",
        seven.summary
    );
}

/// 432: a level read in the last 24 h needs no date; a newest day's highest names its day, in the summary as in the
/// evidence.
#[test]
fn a_level_that_is_not_from_the_last_24_hours_names_its_day() {
    let days: Vec<DriveDay> = (0..14).map(|n| d(n, 0.95, 4, 120.0)).collect();
    let mut recent = telemetry(days.clone());
    recent.drive_writes[0].latest_fill = latest(0.90);
    assert!(
        !run(&ssd(), &recent).summary.contains(" on 2026-10-14"),
        "{}",
        run(&ssd(), &recent).summary
    );
    assert!(
        run(&ssd(), &telemetry(days))
            .summary
            .contains("is 95 % full on 2026-10-14, and"),
        "{}",
        run(&ssd(), &telemetry(vec![])).summary
    );
}

#[test]
fn the_threshold_is_lower_on_a_drive_the_inventory_names_qlc() {
    let mut days: Vec<DriveDay> = (0..10).map(|n| d(n, 0.50, 3, 480.0)).collect();
    for n in 10..14 {
        days.push(d(n, 0.70, 4, 120.0));
    }
    let tlc = run(&ssd(), &telemetry(days.clone()));
    assert_eq!(tlc.state, State::Ok, "{}", tlc.summary);
    let qlc = run(
        &inventory(MODEL, "nvme", Some("D:"), Some("QLC")),
        &telemetry(days),
    );
    assert_eq!(qlc.state, State::Advised, "{}", qlc.summary);
    assert!(
        qlc.actions[0].contains("until it is at most 50 % full"),
        "{:?}",
        qlc.actions
    );
}

/// 363: Perfy installed on a drive that was already full never records an emptier period; its long writes are
/// advised on with low confidence instead of an insufficient-evidence item that never ends.
#[test]
fn a_drive_full_since_its_first_recorded_day_is_advised_with_low_confidence() {
    let always_full: Vec<DriveDay> = (0..14).map(|n| d(n, 0.85, 4, 120.0)).collect();
    let item = run(&ssd(), &telemetry(always_full));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(item.confidence, Some(ConfidenceClass::Low));
    for part in [
        "The Fixture QLC SSD 2TB drive (D:) is 85 % full on 2026-10-14, and its long writes (50 MB/s or more for at \
         least 2 min) ran at a median of 120 MB/s over 56 min in total on 14 days at 85 % full; no day at most 65 % \
         full was recorded to compare them with",
        "most TLC and QLC SSDs write fast into a cache",
        "Confidence low: no slowdown was measured",
    ] {
        assert!(full(&item).contains(part), "{part:?} in {}", full(&item));
    }
    assert!(
        item.actions[0].starts_with(
            "Free space on the Fixture QLC SSD 2TB drive (D:) until it is below 75 % full: delete"
        ),
        "{:?}",
        item.actions
    );
    // Item 410 (BC-3148): no speed was measured to compare, so the ceiling says it is an estimate.
    assert_eq!(
        item.ceiling.as_deref(),
        Some(
            "Long writes that keep the speed of the drive's cache for longer, an estimate from how most TLC and QLC \
             SSDs work, not a speed measured on this drive; reads do not change."
        )
    );
    assert_plain(&item);
}

/// The `disk.fill` evidence line of D11.
fn fill_evidence(item: &Item) -> String {
    item.evidence
        .iter()
        .find(|e| matches!(&e.source, crate::advice::Source::Telemetry(k) if k.starts_with("disk.fill")))
        .map(|e| e.value.clone())
        .unwrap_or_default()
}

/// 370 (BC-3076): a drive freed below the threshold during its newest day is judged by its latest reading; before,
/// that day's highest kept it "95 % full" and advised until the next UTC day.
#[test]
fn a_drive_freed_below_the_threshold_today_is_not_advised() {
    let mut t = telemetry((0..14).map(|n| d(n, 0.95, 4, 120.0)).collect());
    t.drive_writes[0].latest_fill = latest(0.687);
    let item = run(&ssd(), &t);
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(
        item.summary.contains("(D:) is 69 % full"),
        "{}",
        item.summary
    );
}

/// 370: a drive partly freed today and still above the threshold is named with the level it is at.
#[test]
fn a_drive_partly_freed_today_is_named_with_its_latest_level() {
    let mut t = telemetry((0..14).map(|n| d(n, 0.95, 4, 120.0)).collect());
    t.drive_writes[0].latest_fill = latest(0.80);
    let item = run(&ssd(), &t);
    assert!(
        item.summary
            .contains("(D:) is 80 % full, and its long writes"),
        "{}",
        item.summary
    );
}

/// 370: the evidence says where the level comes from: the latest reading, or the newest day's highest with its date
/// when no reading of the last 24 h was passed.
#[test]
fn the_fill_evidence_names_the_reading_it_states() {
    let days: Vec<DriveDay> = (0..14).map(|n| d(n, 0.95, 4, 120.0)).collect();
    let mut t = telemetry(days.clone());
    t.drive_writes[0].latest_fill = latest(0.90);
    assert_eq!(
        [
            fill_evidence(&run(&ssd(), &t)),
            fill_evidence(&run(&ssd(), &telemetry(days)))
        ],
        [
            "90 % at the latest readings (the median of the 15 min to 2026-10-14 12:00 UTC); at least 75 % on 14 days \
             of 14 days",
            "95 % on 2026-10-14; at least 75 % on 14 days of 14 days",
        ]
    );
}

/// 370 (review F01, AGENTS.md section 15): an absurd latest reading (NaN, an infinity, a negative level, one above
/// 100 %) is not a level: the drive is judged by its newest day's highest, dated in the evidence, as without a
/// reading.
#[test]
fn an_absurd_latest_reading_falls_back_to_the_newest_days_highest() {
    let days: Vec<DriveDay> = (0..14).map(|n| d(n, 0.95, 4, 120.0)).collect();
    let without = run(&ssd(), &telemetry(days.clone()));
    for absurd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 2.0] {
        let mut t = telemetry(days.clone());
        t.drive_writes[0].latest_fill = latest(absurd);
        let item = run(&ssd(), &t);
        assert_eq!(
            (item.state, fill_evidence(&item)),
            (without.state, fill_evidence(&without)),
            "{absurd}"
        );
    }
    assert_eq!(
        fill_evidence(&without),
        "95 % on 2026-10-14; at least 75 % on 14 days of 14 days"
    );
}

/// 364: a drive that was full, then freed, then filled again is compared with its emptier period, which came after
/// its first full days (before, only the days before the first full day counted and the drive got the
/// low-confidence advice).
#[test]
fn an_emptier_period_after_full_days_is_compared() {
    let mut days: Vec<DriveDay> = (0..5).map(|n| d(n, 0.85, 4, 120.0)).collect();
    days.extend((5..15).map(|n| d(n, 0.60, 3, 480.0)));
    days.extend((15..19).map(|n| d(n, 0.85, 4, 120.0)));
    let item = run(&ssd(), &telemetry(days));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    for part in [
        "ran at a median of 120 MB/s over 36 min in total on 9 days at 85 % full",
        "against 480 MB/s over 30 min in total on 10 days at 60 % full when it was emptier",
    ] {
        assert!(item.summary.contains(part), "{part:?} in {}", item.summary);
    }
    assert_plain(&item);
}

/// 363: an emptier period with too few long writes cannot be compared either: the same low-confidence advice.
#[test]
fn an_emptier_period_with_too_few_long_writes_is_advised_with_low_confidence() {
    let mut few: Vec<DriveDay> = (0..9).map(|n| d(n, 0.60, 1, 480.0)).collect();
    for n in 10..14 {
        few.push(d(n, 0.85, 4, 120.0));
    }
    let item = run(&ssd(), &telemetry(few));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(item.confidence, Some(ConfidenceClass::Low));
    assert!(
        item.summary.contains(
            "while it was emptier they lasted 9 min, fewer than the 10 min a comparison needs"
        ),
        "{}",
        item.summary
    );
    // BC-132 (review of 363): the reason does not say that no long write was recorded while there were 9 min.
    let why = item.why.clone().unwrap_or_default();
    assert!(
        why.contains("not enough long writes while the drive was emptier"),
        "{why}"
    );
    assert!(
        !full(&item).contains("no long write was recorded"),
        "{}",
        full(&item)
    );
    assert_plain(&item);
}

/// BC-132 (review of 363): emptier days without any long write are named as such, not as long writes that "lasted
/// 0 s".
#[test]
fn emptier_days_without_a_long_write_say_so() {
    let mut none: Vec<DriveDay> = (0..9).map(|n| d(n, 0.60, 0, 480.0)).collect();
    for n in 10..14 {
        none.push(d(n, 0.85, 4, 120.0));
    }
    let item = run(&ssd(), &telemetry(none));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(item.confidence, Some(ConfidenceClass::Low));
    assert!(
        item.summary
            .contains("; no long write was recorded on its emptier days to compare them with"),
        "{}",
        item.summary
    );
    assert!(!full(&item).contains("lasted 0"), "{}", full(&item));
    assert_plain(&item);
}

/// Without enough long writes on the full days, the fill does not matter to the user yet: no advice.
#[test]
fn too_few_long_writes_on_the_full_days_give_no_conclusion() {
    let short: Vec<DriveDay> = (0..4).map(|n| d(n, 0.85, 2, 120.0)).collect();
    let item = run(&ssd(), &telemetry(short));
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.summary.contains("no day at most"), "{}", item.summary);
    assert_plain(&item);

    let mut compared: Vec<DriveDay> = (0..10).map(|n| d(n, 0.60, 3, 480.0)).collect();
    for n in 10..14 {
        compared.push(d(n, 0.85, 2, 120.0));
    }
    let item = run(&ssd(), &telemetry(compared));
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.summary
            .contains("fewer than the 10 min each side needs"),
        "{}",
        item.summary
    );
    assert_plain(&item);
}

/// 363: a measured slowdown on one drive keeps its medium confidence; a full drive with nothing to compare is
/// named in a note.
#[test]
fn a_measured_slowdown_keeps_its_confidence_and_names_an_uncompared_drive_in_a_note() {
    const OTHER: &str = "Fixture TLC SSD 1TB";
    let pairs = [
        ("disk.count", "2"),
        ("disk.0.model", MODEL),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "D:"),
        ("disk.1.model", OTHER),
        ("disk.1.class", "nvme"),
        ("disk.1.volumes", "E:"),
    ];
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    let inv = Snapshot::new(day(20), items).expect("snapshot");
    let t = Telemetry {
        drive_writes: vec![
            DriveWrites {
                model: MODEL.to_owned(),
                days: filling(480.0, 120.0),
                latest_fill: None,
                not_read: Vec::new(),
            },
            DriveWrites {
                model: OTHER.to_owned(),
                days: (0..14).map(|n| d(n, 0.90, 4, 300.0)).collect(),
                latest_fill: None,
                not_read: Vec::new(),
            },
        ],
        ..Telemetry::default()
    };
    let item = run(&inv, &t);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert!(
        item.summary
            .starts_with("The Fixture QLC SSD 2TB drive (D:) is 85 % full"),
        "{}",
        item.summary
    );
    assert_eq!(item.notes.len(), 1, "{:?}", item.notes);
    assert!(
        item.notes[0].starts_with("The Fixture TLC SSD 1TB drive (E:) is 90 % full")
            && item.notes[0]
                .ends_with("no slowdown could be measured on it, but the same advice may apply."),
        "{:?}",
        item.notes
    );
    assert_plain(&item);
}

#[test]
fn absurd_values_are_no_data_and_never_fire() {
    let mut days = filling(480.0, 120.0);
    for (i, day) in days.iter_mut().enumerate() {
        day.fill = Some([f64::NAN, f64::INFINITY, -0.5, 7.0][i % 4]);
        day.long_write_rates = vec![f64::NAN, -1.0, f64::INFINITY, 0.0];
    }
    let item = run(&ssd(), &telemetry(days));
    assert!(!item.state.fires(), "{}", item.summary);
    // Rates that cannot be readings leave the comparison without minutes.
    let mut rates = filling(480.0, 120.0);
    for day in &mut rates {
        day.long_write_rates = vec![f64::NAN; 20];
    }
    assert_eq!(
        run(&ssd(), &telemetry(rates)).state,
        State::InsufficientEvidence
    );
}

#[test]
fn the_order_of_days_and_drives_does_not_change_the_item() {
    let a = run(&ssd(), &telemetry(filling(480.0, 120.0)));
    let mut days = filling(480.0, 120.0);
    days.reverse();
    days.swap(2, 9);
    assert_eq!(run(&ssd(), &telemetry(days)), a);
}

/// Item 383 (T2-43): a drive judged fine is not named under "cannot be judged yet"; it gets its own sentence.
#[test]
fn a_drive_judged_fine_is_not_named_as_one_that_cannot_be_judged() {
    let items = [
        ("disk.count", "2"),
        ("disk.0.model", MODEL),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "D:"),
        ("disk.1.model", "Fixture TLC SSD 1TB"),
        ("disk.1.class", "nvme"),
        ("disk.1.volumes", "E:"),
    ]
    .iter()
    .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
    .collect();
    let inv = Snapshot::new(day(20), items).expect("snapshot");
    // D: is full on 4 days without a long write: not judged. E: is 40 % full.
    let full_days: Vec<DriveDay> = (0..4).map(|n| d(n, 0.85, 0, 0.0)).collect();
    let t = Telemetry {
        drive_writes: vec![
            DriveWrites {
                model: MODEL.to_owned(),
                days: full_days,
                latest_fill: None,
                not_read: Vec::new(),
            },
            DriveWrites {
                model: "Fixture TLC SSD 1TB".to_owned(),
                days: vec![d(0, 0.40, 0, 0.0)],
                latest_fill: None,
                not_read: Vec::new(),
            },
        ],
        ..Telemetry::default()
    };
    let item = run(&inv, &t);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.summary.ends_with(
            ": the slowdown of a nearly full SSD cannot be judged yet. The Fixture TLC SSD 1TB drive (E:) is 40 % \
             full on 2026-10-01: no slowdown from the fill level."
        ),
        "{}",
        item.summary
    );
    assert_plain(&item);
}

/// D11 at its bounds: a drive at exactly the 75 % threshold, full on exactly 3 days, with exactly 10 min of long
/// writes on each side has its two sides compared: a measured slowdown, of medium confidence.
#[test]
fn d11_judges_a_drive_exactly_at_its_bounds() {
    let mut days: Vec<DriveDay> = (0..10).map(|n| d(n, 0.60, 1, 480.0)).collect();
    days.extend([
        d(10, 0.80, 4, 120.0),
        d(11, 0.82, 3, 120.0),
        d(12, 0.75, 3, 120.0),
    ]);
    let item = run(&ssd(), &telemetry(days));
    assert_eq!(
        (item.state, item.confidence),
        (State::Advised, Some(ConfidenceClass::Medium)),
        "{}",
        item.summary
    );
}

/// Only minutes with a positive rate count as long writes, and only days with one count as days of a side.
#[test]
fn d11_counts_only_minutes_and_days_with_a_usable_rate() {
    let mut days = filling(480.0, 120.0);
    days.push(d(-1, 0.50, 0, 480.0));
    days.push(d(14, 0.85, 5, 0.0));
    let item = run(&ssd(), &telemetry(days));
    for part in [
        "over 16 min in total on 4 days at 80 % to 85 % full",
        "480 MB/s over 30 min in total on 10 days at 60 % to 64 % full",
    ] {
        assert!(full(&item).contains(part), "{part:?} in {}", full(&item));
    }
}

/// Without a drive class, only the drive's own NVMe series make it an SSD; with hard disks only, D11 does not apply,
/// and without any class it says so.
#[test]
fn d11_reads_the_class_of_its_own_drives_only() {
    let mut t = telemetry(filling(480.0, 120.0));
    t.disks.push(DiskSummary {
        model: "Another NVMe drive".to_owned(),
        protocol: DiskProtocol::Nvme,
        crc_errors: None,
    });
    assert_eq!(d11(Inv(None), &t).state, State::InsufficientEvidence);
    let hdd = run(
        &inventory(MODEL, "hdd", Some("D:"), None),
        &telemetry(filling(480.0, 120.0)),
    );
    assert_eq!(
        (
            hdd.state,
            hdd.confidence,
            hdd.why.as_deref(),
            hdd.summary.as_str()
        ),
        (
            State::NotApplicable,
            Some(ConfidenceClass::High),
            Some("the class of each drive is read from Windows"),
            "No SSD with a stored write speed: hard disks are not judged by this check."
        )
    );
    let unknown = d11(Inv(None), &telemetry(filling(480.0, 120.0)));
    assert_eq!(
        (
            unknown.confidence,
            unknown.why.as_deref(),
            unknown.summary.as_str()
        ),
        (None, None, "Whether the drives are SSDs is not known.")
    );
}

/// The entry of the drive's `metric` with readings that could not be read (item 557).
fn not_read(metric: &str) -> crate::advice::inputs::NotRead {
    crate::advice::inputs::NotRead {
        metric: metric.to_owned(),
        entity: MODEL.to_owned(),
        seconds: 86_400,
        cause: format!(
            "{metric}: the rollup of the day of 2026-10-03T00:00:00Z does not decode (bad checksum)"
        ),
        oldest: false,
    }
}

/// Item 557 (BC-977, BC-3443): fill level or write readings of the drive that could not be read (a stored rollup row
/// that does not decode) may hold the emptier days or the long writes the comparison lacks, so D11 states no absence
/// from them: a drive full with nothing read to compare is not judged (before: "no day at most 65 % full was
/// recorded", advised), nor one whose long writes kept their speed, and a drive with no fill level read is not one
/// whose fill level is not stored.
#[test]
fn readings_that_could_not_be_read_are_never_an_absence() {
    let always_full: Vec<DriveDay> = (0..14).map(|n| d(n, 0.85, 4, 120.0)).collect();
    let mut t = telemetry(always_full);
    t.drive_writes[0].not_read.push(not_read("disk.fill"));
    let item = run(&ssd(), &t);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert_eq!(
        item.summary,
        "Some of the fill level or write readings of the Fixture QLC SSD 2TB drive (D:) could not be read (the \
         stored data is damaged): the slowdown of a nearly full SSD cannot be judged yet."
    );
    assert_eq!(item.missing, [not_read("disk.fill").missing()]);
    assert_plain(&item);
    // Long writes that kept their speed: the writes not read may hold slower ones.
    let mut t = telemetry(filling(480.0, 450.0));
    t.drive_writes[0]
        .not_read
        .push(not_read("disk.write.bytes"));
    let item = run(&ssd(), &t);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    // No fill level read at all.
    let mut t = telemetry(Vec::new());
    t.drive_writes[0].not_read.push(not_read("disk.fill"));
    let item = run(&ssd(), &t);
    assert!(
        item.summary
            .starts_with("Some of the fill level or write readings"),
        "{}",
        item.summary
    );
}

/// Item 557: what the readings read show stays: a slowdown is advised with a note, a drive below the threshold at its
/// latest reading read is fine, and another drive's entry changes nothing.
#[test]
fn readings_that_could_not_be_read_keep_what_the_readings_read_show() {
    let mut t = telemetry(filling(480.0, 120.0));
    t.drive_writes[0]
        .not_read
        .push(not_read("disk.write.bytes"));
    let item = run(&ssd(), &t);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(
        item.notes,
        [
            "Some of the fill level or write readings of the Fixture QLC SSD 2TB drive (D:) could not be read (the \
          stored data is damaged): the speeds compared come from the readings read."
        ]
    );
    assert_eq!(item.missing, [not_read("disk.write.bytes").missing()]);
    let mut t = telemetry((0..14).map(|n| d(n, 0.95, 4, 120.0)).collect());
    t.drive_writes[0].latest_fill = latest(0.5);
    t.drive_writes[0].not_read.push(not_read("disk.fill"));
    assert_eq!(run(&ssd(), &t).state, State::Ok);
    let mut t = telemetry(filling(480.0, 450.0));
    t.not_read.push(crate::advice::inputs::NotRead {
        entity: "Another SSD".to_owned(),
        ..not_read("disk.fill")
    });
    assert_eq!(run(&ssd(), &t).state, State::Ok);
}

/// Review 557-correctness-2: two drives of one model are two drives; the readings one of them could not read (its own
/// entries, [`DriveWrites::not_read`]) leave the other judged, and a `Telemetry::not_read` entry of the model (D17's
/// input, which cannot tell them apart) changes neither. Before, D11 matched the entries by model, so the twin whose
/// readings all read was not judged either.
#[test]
fn the_readings_one_drive_could_not_read_leave_its_twin_judged() {
    let mut t = telemetry(filling(480.0, 450.0));
    let twin = t.drive_writes[0].clone();
    t.drive_writes[0].not_read.push(not_read("disk.fill"));
    t.drive_writes.push(twin);
    t.not_read.push(not_read("disk.write.bytes"));
    let item = run(&ssd(), &t);
    assert_eq!(item.missing, [not_read("disk.fill").missing()]);
    assert!(
        item.summary.contains("could not be read"),
        "the drive with readings not read: {}",
        item.summary
    );
    // Only the twin, alone: judged as without the entries.
    let mut t = telemetry(filling(480.0, 450.0));
    t.not_read.push(not_read("disk.fill"));
    assert_eq!(run(&ssd(), &t).state, State::Ok);
}

/// Item 558 (BC-3443): a read of the drives' fill levels and long writes that failed whole (or failed for this drive)
/// passes the drive without days; D11 says that the readings could not be read because the read failed, never that no
/// fill level is stored. Before, such a drive read as one with no fill level stored.
#[test]
fn a_read_error_of_the_fill_levels_is_no_fill_level_that_is_not_stored() {
    use crate::advice::inputs::NotRead;
    let stored = run(&ssd(), &telemetry(Vec::new()));
    assert!(
        stored
            .summary
            .starts_with("No fill level of the SSDs is stored"),
        "{}",
        stored.summary
    );
    let expected = "Some of the fill level or write readings of the Fixture QLC SSD 2TB drive (D:) could not be read \
                    (the read of the stored data failed): the slowdown of a nearly full SSD cannot be judged yet.";
    for entry in [
        NotRead::read_error("disk.fill", "", "read: disk I/O error"),
        NotRead::read_error("disk.write.bytes", MODEL, "read: disk I/O error"),
    ] {
        let mut t = telemetry(Vec::new());
        // A read of every drive's history names no drive; one of this drive's history is the drive's own.
        if entry.entity.is_empty() {
            t.not_read.push(entry.clone());
        } else {
            t.drive_writes[0].not_read.push(entry.clone());
        }
        let item = run(&ssd(), &t);
        assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
        assert_eq!(item.summary, expected);
        assert_eq!(item.missing, [entry.missing()]);
        assert_plain(&item);
    }
}
