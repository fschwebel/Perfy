//! D17 free space on the Windows drive (item 410, gap G-13 of the coverage catalogue; item 419; advisor.md §3 D17):
//! how much space is free on the disk that holds Windows, from the free bytes Perfy stores every minute (`disk.free`,
//! sensors.md §6.3, [`DriveFree`]), against the free space Microsoft gives for Windows updates.
//!
//! Source (Microsoft Support, "Free up space for Windows updates", read 2026-11-23): "The total free disk space your
//! device requires to complete an update varies. Typically, feature updates require 6 GB – 11 GB or more of free
//! space, while quality updates require 2 GB – 3 GB or more."; "For devices with reserved storage, an update will first
//! use the reserved storage space before using other disk space."; the steps, under Start > Settings > System >
//! Storage: "Turn on Storage Sense", and "Select Cleanup recommendations, review the suggested files, and then select
//! Clean up."
//!
//! The rule (item 419): the upper end of each of Microsoft's ranges is the threshold. Below [`QUALITY_UPDATE_BYTES`]
//! a monthly quality update can need more than is free (advised, Warning: the monthly updates carry the security
//! fixes); below [`FEATURE_UPDATE_BYTES`] a feature update can (advised, Info); from there the drive has what
//! Microsoft gives for both (ok). Why the upper ends: Microsoft gives each need as a range "or more", so a drive below
//! the upper end lacks the space that some update of that kind needs, which the step remedies, while Perfy cannot tell
//! which update comes next. Why GB of 10^9 bytes: Windows writes sizes in binary units labelled GB, so Microsoft's GB
//! may be 2^30 bytes; less than 3 x 10^9 bytes is less than 3 GB in either reading. Reserved storage, which an update
//! uses first, is not read (no documented reading without administrator rights): a note says so.
//!
//! The free space is that of the disk's volumes together, as stored: with one drive letter on the Windows disk it is
//! the Windows drive's; with several, the Windows drive has at most that much free, so a shortage is certain and
//! enough space is not (information). Without a free space reading (a store from before item 419), the fill level
//! read for D11 ([`DriveWrites::latest_fill`]) is stated as information, as item 410 did. When the SSD fill level item
//! already advises freeing space on this drive, D17 does not repeat the step (BC-3172): it states the reading and
//! points to that item.

use super::inputs::{DriveWrites, FILL_LEVEL_MINUTES, Telemetry};
use super::rules::Inv;
use super::words;
use super::{Check, Evidence, Item, RuleId, Severity, State};
use crate::label::ConfidenceClass;
use perfy_model::time::Timestamp;

/// The upper end of Microsoft's "2 GB – 3 GB or more" for a monthly quality update, in bytes.
pub const QUALITY_UPDATE_BYTES: f64 = 3e9;
/// The upper end of Microsoft's "6 GB – 11 GB or more" for a feature update, in bytes.
pub const FEATURE_UPDATE_BYTES: f64 = 11e9;
/// The most free bytes a reading can hold: 2^60 bytes, the plausible range of byte counts (the store flags a larger
/// one implausible).
const MAX_FREE_BYTES: f64 = 1_152_921_504_606_846_976.0;
/// Hours before the evaluation in which the newest free space reading is taken (`advice_cmd::drive_free`), as D11
/// takes the latest fill level.
pub const FREE_HOURS: i64 = 24;

/// Microsoft's figures of the free space updates need, as the texts give them.
const UPDATES_NEED: &str = "typically 2 GB to 3 GB or more for a monthly quality update and 6 GB to 11 GB or more for \
                            a feature update, as Microsoft gives them";

/// Where Windows shows the free space and frees some (Microsoft, "Free up space for Windows updates" and "Free up
/// drive space in Windows").
pub const STORAGE_NOTE: &str = "Settings, System, Storage shows how much space is free; its Cleanup recommendations \
                                and Storage Sense remove temporary files and other files Windows no longer needs.";

/// Reserved storage, which an update uses first and Perfy does not read (Microsoft, "Free up space for Windows
/// updates").
pub const RESERVED_NOTE: &str = "Where Windows keeps reserved storage for updates, an update uses it before the free \
                                 space; Perfy does not read whether this PC has some.";

/// The step that turns on Storage Sense (Microsoft, "Free up space for Windows updates": "Turn on Storage Sense").
pub const STORAGE_SENSE_STEP: &str = "Turn on Storage Sense on the same page, so that Windows removes temporary files \
                                      on its own.";

/// D17 (item 419): the free space of one physical disk's fixed volumes together, from its `disk.free` series.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveFree {
    /// The disk's model, from its entity key (the serial is never passed).
    pub model: String,
    /// The start of the minute of the newest reading of the last 24 h.
    pub at: Timestamp,
    /// The free bytes: the median of the readings of the [`FILL_LEVEL_MINUTES`] up to the newest, as D11 takes the
    /// fill level.
    pub bytes: f64,
}

/// A fill level that can be a reading (0 to 1, a little above 1 tolerated as rounding, as D11 takes it).
fn usable_fill(f: f64) -> Option<f64> {
    (f.is_finite() && (0.0..=1.05).contains(&f)).then_some(f.min(1.0))
}

/// A free space that can be a reading: finite, 0 or more, at most [`MAX_FREE_BYTES`].
fn usable_free(b: f64) -> Option<f64> {
    (b.is_finite() && (0.0..=MAX_FREE_BYTES).contains(&b)).then_some(b)
}

/// A byte amount in decimal units, `tenths` of 0.1 GB or `mb` MB: below 1 GB whole MB, below 100 GB GB with one
/// decimal, whole GB above.
fn amount(bytes: f64, round: fn(f64) -> f64) -> String {
    if bytes < 1e9 {
        format!("{:.0} MB", round(bytes / 1e6))
    } else if bytes < 100e9 {
        let tenths = round(bytes / 1e8) as u64;
        format!("{}.{} GB", tenths / 10, tenths % 10)
    } else {
        format!("{:.0} GB", round(bytes / 1e9))
    }
}

/// The free space a drive has, rounded down: it has at least that much free.
pub fn free_text(bytes: f64) -> String {
    amount(bytes, f64::floor)
}

/// An amount to free, rounded up: at least that much frees enough.
pub fn to_free_text(bytes: f64) -> String {
    amount(bytes, f64::ceil)
}

/// D17 over the inventory's Windows disk and the stored free space (else fill level); `items` are the setup checks
/// evaluated before it, whose SSD fill level step this item does not repeat.
pub fn d17(inv: Inv<'_>, telemetry: &Telemetry, items: &[Item]) -> Item {
    let mut item = Item::new(RuleId::D17, Check::DayZero, State::InsufficientEvidence, "");
    let disks = inv.indices("disk");
    let system: Vec<&String> = disks
        .iter()
        .filter(|i| inv.get(&format!("disk.{i}.system")).map(str::trim) == Some("yes"))
        .collect();
    let [i] = system.as_slice() else {
        if system.is_empty() {
            item.missing
                .push("inventory disk.<i>.system (the disk that holds Windows)".to_owned());
            item.summary = "Which disk holds Windows is not in the inventory.".to_owned();
        } else {
            for i in &system {
                let key = format!("disk.{i}.system");
                item.evidence.push(Evidence::inventory(&key, "yes"));
            }
            item.summary = "The inventory names several disks as the one that holds Windows, so its free space \
                            cannot be told apart."
                .to_owned();
        }
        return item;
    };
    let system_key = format!("disk.{i}.system");
    item.evidence.push(Evidence::inventory(&system_key, "yes"));
    let model_key = format!("disk.{i}.model");
    let Some(model) = inv.get(&model_key).map(str::trim).filter(|m| !m.is_empty()) else {
        item.missing.push(format!("inventory {model_key}"));
        item.summary =
            "The model of the disk that holds Windows is not in the inventory.".to_owned();
        return item;
    };
    item.evidence.push(Evidence::inventory(&model_key, model));
    let volumes_key = format!("disk.{i}.volumes");
    let letters: Vec<&str> = inv
        .get(&volumes_key)
        .map(|v| v.split_whitespace().collect())
        .unwrap_or_default();
    if !letters.is_empty() {
        item.evidence
            .push(Evidence::inventory(&volumes_key, letters.join(" ")));
    }
    // Two disks of one model cannot be told apart: the readings are passed by model.
    let same_model = disks
        .iter()
        .filter(|d| {
            inv.get(&format!("disk.{d}.model"))
                .is_some_and(|m| crate::mapper::same_disk_model(m, model))
        })
        .count();
    let drives: Vec<&DriveWrites> = telemetry
        .drive_writes
        .iter()
        .filter(|w| crate::mapper::same_disk_model(&w.model, model))
        .collect();
    let frees: Vec<&DriveFree> = telemetry
        .drive_free
        .iter()
        .filter(|f| crate::mapper::same_disk_model(&f.model, model))
        .collect();
    if same_model > 1 || drives.len() > 1 || frees.len() > 1 {
        item.summary = format!(
            "Two disks of the model {model} are in this PC, so the free space of the one that holds Windows cannot \
             be told apart."
        );
        return item;
    }
    let drive = drives.first().copied();
    let fill = drive
        .and_then(|w| w.latest_fill)
        .and_then(|l| usable_fill(l.fill).map(|f| (l.at, f)));
    let free = frees
        .first()
        .and_then(|f| usable_free(f.bytes).map(|b| (f.at, b, f.model.as_str())));
    let when = |at: Timestamp| {
        format!(
            "the median of the {FILL_LEVEL_MINUTES} min to {}",
            super::date::utc_minute_text(at)
        )
    };
    let free_missing = format!(
        "telemetry disk.free of {model} in the last 24 h (the free space of the disk that holds Windows)"
    );
    if let Some((at, f)) = fill {
        item.evidence.push(Evidence::telemetry(
            &format!("disk.fill of {model}"),
            format!("{} ({})", words::pct(f), when(at)),
        ));
    }
    // The SSD fill level item's step frees space on this very drive (its step names the drive by the model of its
    // stored series): no second step (BC-3172).
    let stored_model = drive.map_or(model, |w| w.model.as_str());
    let free_model = free.map_or(stored_model, |(_, _, m)| m);
    let freed_by_d11 = items.iter().any(|i| {
        i.rule == RuleId::D11
            && i.check == Check::DayZero
            && i.state == State::Advised
            && i.actions.iter().any(|a| {
                a.starts_with("Free space on")
                    && (a.contains(stored_model) || a.contains(free_model))
            })
    });
    let d11_note = format!(
        "{} advises freeing space on this drive.",
        RuleId::D11.title()
    );
    // Item 557 (BC-977, BC-3443): the newest free space or fill level readings of the disk that may lie in stored data
    // that does not decode: the reading is not known, never "not recorded".
    // Item 558 (BC-3443): a read of the metric that failed whole (no entity named) holds for this disk too.
    let unread = |metric: &str| {
        telemetry.not_read.iter().find(|n| {
            !n.oldest
                && n.metric == metric
                && (n.is_read_error_of_all() || crate::mapper::same_disk_model(&n.entity, model))
        })
    };
    let Some((at, bytes, _)) = free else {
        let free_unread = unread("disk.free");
        item.missing
            .push(free_unread.map_or(free_missing, |n| n.missing()));
        if fill.is_none()
            && let Some(n) = unread("disk.fill")
        {
            item.missing.push(n.missing());
        }
        let Some((fill_at, f)) = fill else {
            item.summary = match free_unread {
                Some(n) => format!(
                    "The newest reading of the free space on the disk that holds Windows could not be read ({}), so \
                     whether updates have room is not known.",
                    n.why_unread()
                ),
                None => "How much space is free on the disk that holds Windows was not recorded in the last 24 hours."
                    .to_owned(),
            };
            return item;
        };
        let no_free = match free_unread {
            Some(n) => format!(
                "Perfy could not read the newest reading of the drive's free space ({})",
                n.why_unread()
            ),
            None => {
                "Perfy has no reading of the drive's free space in the last 24 hours".to_owned()
            }
        };
        // Item 410's information, from the fill level alone (a store from before item 419).
        let (subject, across) = subject(&letters);
        item.state = State::Ok;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("the fill level is read from Windows every minute".to_owned());
        item.summary = format!(
            "{subject} is {} full{across} at the latest readings ({}): Windows needs free space on its drive to \
             install updates, {UPDATES_NEED}. {no_free}, so it cannot tell whether that much is free.",
            words::pct(f),
            when(fill_at)
        );
        item.notes.push(if freed_by_d11 {
            d11_note
        } else {
            STORAGE_NOTE.to_owned()
        });
        return item;
    };
    item.evidence.push(Evidence::telemetry(
        &format!("disk.free of {model}"),
        format!("{} ({})", free_text(bytes), when(at)),
    ));
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some("the free space is read from Windows every minute".to_owned());
    let (subject, across) = subject(&letters);
    let has = format!(
        "{subject} has {} free{across} at the latest readings ({})",
        free_text(bytes),
        when(at)
    );
    // With one letter on the disk its free space is the Windows drive's; with several or none known, the Windows
    // drive has at most that much.
    let alone = letters.len() == 1;
    let drive_name = match letters.as_slice() {
        [one] => format!("the Windows drive ({one})"),
        _ => "the Windows drive".to_owned(),
    };
    if bytes >= FEATURE_UPDATE_BYTES {
        item.state = State::Ok;
        item.summary = if alone {
            format!(
                "{has}: Windows needs free space on its drive to install updates, {UPDATES_NEED}, so updates have \
                 room."
            )
        } else {
            format!(
                "{has}: Windows needs free space on its own drive to install updates, {UPDATES_NEED}. Perfy records \
                 the free space of the whole disk, not of each drive, so it cannot tell how much of it is on the \
                 Windows drive."
            )
        };
        item.notes.push(if freed_by_d11 {
            d11_note
        } else {
            STORAGE_NOTE.to_owned()
        });
        return item;
    }
    let monthly = bytes < QUALITY_UPDATE_BYTES;
    let short = if monthly {
        "so even a monthly update can need more than is free"
    } else {
        "so a feature update can need more than is free"
    };
    let on_windows = if alone {
        String::new()
    } else {
        " on the Windows drive, which has at most that much".to_owned()
    };
    item.summary = format!(
        "{has}: Windows needs free space on its drive to install updates, {UPDATES_NEED}, {short}{on_windows}."
    );
    if freed_by_d11 {
        // The SSD fill level item gives the step for this drive: information that points to it (BC-3172).
        item.state = State::Ok;
        item.notes.push(d11_note);
        item.notes.push(RESERVED_NOTE.to_owned());
        return item;
    }
    item.state = State::Advised;
    item.severity = if monthly {
        Severity::Warning
    } else {
        Severity::Info
    };
    let feature = to_free_text(FEATURE_UPDATE_BYTES - bytes);
    let how = "in Settings, System, Storage, select Cleanup recommendations, review the suggested files and select \
               Clean up.";
    item.actions = vec![
        if monthly {
            format!(
                "Free at least {} on {drive_name} for the monthly updates, and {feature} in all for a feature update: \
                 {how}",
                to_free_text(QUALITY_UPDATE_BYTES - bytes)
            )
        } else {
            format!("Free at least {feature} on {drive_name} for a feature update: {how}")
        },
        STORAGE_SENSE_STEP.to_owned(),
    ];
    item.notes.push(RESERVED_NOTE.to_owned());
    item
}

/// How the texts name the disk that holds Windows: the Windows drive when it has one letter, the disk with its letters
/// otherwise.
fn subject(letters: &[&str]) -> (String, String) {
    match letters {
        [] => ("The disk that holds Windows".to_owned(), String::new()),
        [one] => (format!("The Windows drive ({one})"), String::new()),
        [init @ .., last] => (
            "The disk that holds Windows".to_owned(),
            format!(" across its drives {} and {last}", init.join(", ")),
        ),
    }
}

#[cfg(test)]
#[path = "system_volume_tests.rs"]
mod tests;
