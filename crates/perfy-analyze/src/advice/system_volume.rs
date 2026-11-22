//! D17 free space on the Windows drive (item 410, gap G-13 of the coverage catalogue; advisor.md §3 D17): how full the
//! disk that holds Windows is, from the fill level Perfy stores every minute (`disk.fill`, sensors.md §6.3, read for
//! D11 as [`DriveWrites::latest_fill`]).
//!
//! Microsoft gives the free space updates need in GB ("Free up space for Windows updates", Microsoft Support, read
//! 2026-11-22: "Typically, feature updates require 6 GB – 11 GB or more of free space, while quality updates require
//! 2 GB – 3 GB or more"), and no share of the drive; Perfy stores the share used, not the drive's size (the inventory
//! records no sizes). No documented threshold applies to a share, so the item is information that states the reading,
//! names Microsoft's figures and the way to see and free space (Settings, System, Storage: Cleanup recommendations
//! and Storage Sense, the same page), and gives no step. When the SSD fill level item already advises freeing space
//! on this drive, the note points to it instead of repeating it.

use super::inputs::{DriveWrites, FILL_LEVEL_MINUTES, Telemetry};
use super::rules::Inv;
use super::words;
use super::{Check, Evidence, Item, RuleId, State};
use crate::label::ConfidenceClass;

/// Microsoft's figures of the free space updates need, as the texts give them.
const UPDATES_NEED: &str = "typically 2 GB to 3 GB or more for a monthly quality update and 6 GB to 11 GB or more for \
                            a feature update, as Microsoft gives them";

/// Where Windows shows the free space and frees some (Microsoft, "Free up space for Windows updates" and "Free up
/// drive space in Windows").
pub const STORAGE_NOTE: &str = "Settings, System, Storage shows how much space is free; its Cleanup recommendations \
                                and Storage Sense remove temporary files and other files Windows no longer needs.";

/// A fill level that can be a reading (0 to 1, a little above 1 tolerated as rounding, as D11 takes it).
fn usable_fill(f: f64) -> Option<f64> {
    (f.is_finite() && (0.0..=1.05).contains(&f)).then_some(f.min(1.0))
}

/// D17 over the inventory's Windows disk and the stored fill levels; `items` are the setup checks evaluated before it,
/// whose SSD fill level step this item does not repeat.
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
            item.summary = "The inventory names several disks as the one that holds Windows, so its fill level \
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
    // Two disks of one model cannot be told apart: the fill levels are passed by model.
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
    if same_model > 1 || drives.len() > 1 {
        item.summary = format!(
            "Two disks of the model {model} are in this PC, so the fill level of the one that holds Windows cannot \
             be told apart."
        );
        return item;
    }
    let drive = drives.first();
    let level = drive
        .and_then(|w| w.latest_fill)
        .and_then(|l| usable_fill(l.fill).map(|f| (l.at, f)));
    let Some((at, fill)) = level else {
        item.missing.push(format!(
            "telemetry disk.fill of {model} in the last 24 h (the fill level of the disk that holds Windows)"
        ));
        item.summary =
            "How full the disk that holds Windows is was not recorded in the last 24 hours."
                .to_owned();
        return item;
    };
    let when = format!(
        "the median of the {FILL_LEVEL_MINUTES} min to {}",
        super::date::utc_minute_text(at)
    );
    item.evidence.push(Evidence::telemetry(
        &format!("disk.fill of {model}"),
        format!("{} ({when})", words::pct(fill)),
    ));
    // A disk with several drive letters: the share is of all of them together.
    let (subject, across) = match letters.as_slice() {
        [] => ("The disk that holds Windows".to_owned(), String::new()),
        [one] => (format!("The Windows drive ({one})"), String::new()),
        [init @ .., last] => (
            "The disk that holds Windows".to_owned(),
            format!(" across its drives {} and {last}", init.join(", ")),
        ),
    };
    item.state = State::Ok;
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some("the fill level is read from Windows every minute".to_owned());
    item.summary = format!(
        "{subject} is {} full{across} at the latest readings ({when}): Windows needs free space on its drive to \
         install updates, {UPDATES_NEED}. Perfy records how full the drive is, not its size, so it cannot tell \
         whether that much is free.",
        words::pct(fill)
    );
    // No duplicated step: the SSD fill level item's step frees space on this very drive (its step names the drive by
    // the model of its stored series).
    let stored_model = drive.map_or(model, |w| w.model.as_str());
    let freed_by_d11 = items.iter().any(|i| {
        i.rule == RuleId::D11
            && i.check == Check::DayZero
            && i.state == State::Advised
            && i.actions
                .iter()
                .any(|a| a.starts_with("Free space on") && a.contains(stored_model))
    });
    item.notes.push(if freed_by_d11 {
        format!(
            "{} advises freeing space on this drive.",
            RuleId::D11.title()
        )
    } else {
        STORAGE_NOTE.to_owned()
    });
    item
}

#[cfg(test)]
#[path = "system_volume_tests.rs"]
mod tests;
