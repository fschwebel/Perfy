//! D11 SSD fill level (next step 47, SSD-FILL; advisor.md §3 D11): an SSD writes fast into a cache of fast flash
//! carved out of its free space, and that cache shrinks as the drive fills (most on TLC and QLC drives), so long
//! writes on a nearly full drive fall to the slower native speed of its flash. The rule compares, on the same drive,
//! the long writes of the days it was above the fill threshold with those of the days when it was emptier, before
//! or after them (364). 363: a full drive with long writes and no emptier period to compare them with (Perfy
//! installed on a drive that was already full) is advised with low confidence, from how most TLC and QLC drives work.
//!
//! Inputs: per drive with a stored write rate, per UTC day, the highest fill level and the minute rates of its long
//! writes, and its latest fill level ([`DriveWrites`]); the inventory's `disk.<i>.{model,class,volumes,nand}` for the
//! medium (HDDs are left out), the drive letters and the NAND type. A fill reached on fewer than [`FULL_DAYS_MIN`]
//! days is a one-off and is not judged, once the drive was read on [`OBSERVED_DAYS_MIN`] days (432); on fewer days
//! the item waits. 370: the level the drive is at, which decides whether it is judged and which the texts name, is
//! its latest reading, not the highest of its newest day (a drive freed today read as
//! still full until the next UTC day); 375: the median of its readings of the [`FILL_LEVEL_MINUTES`] up to the
//! newest one, whose minute the evidence states.

use super::inputs::{
    DiskProtocol, DriveDay, DriveWrites, FILL_LEVEL_MINUTES, LONG_WRITE_MIN_BPS,
    LONG_WRITE_RUN_MINUTES, NotRead, Telemetry,
};
use super::rules::Inv;
use super::words;
use super::{Check, Evidence, Item, RuleId, State, date::Date};
use crate::label::ConfidenceClass;

/// The certainty reason of a measured verdict: what was read, and the reason of its Medium class (item 383, T2-28).
const RECORDED: &str = "the fill level and the write speed of each drive are recorded every minute, but the speed of \
     a long write also depends on where the data came from, which is not recorded";

/// The fill level above which the rule looks for slower long writes [P] (advisor.md D11: about 75-80 %).
pub const FILL_THRESHOLD: f64 = 0.75;
/// The same on a drive whose inventory names QLC flash, whose fast cache shrinks earlier [P].
pub const FILL_THRESHOLD_QLC: f64 = 0.65;
/// An earlier day counts as "emptier" when its fill was at least this much below the threshold [P].
pub const EMPTIER_MARGIN: f64 = 0.10;
/// Days at or above the threshold before the fill counts (fewer: a one-off fill) [P].
pub const FULL_DAYS_MIN: usize = 3;
/// 432 (BC-3236): days with a fill reading before a fill on fewer than [`FULL_DAYS_MIN`] of them is called a one-off
/// [P]. A week is the span in which a copy that is then moved or deleted ends, and in which a lasting fill would have
/// reached [`FULL_DAYS_MIN`] days with room to spare; a drive read on fewer days than that may be at the start of a
/// lasting fill, and its item waits.
pub const OBSERVED_DAYS_MIN: usize = 7;
/// Minutes of long writes each side needs before speeds are compared [P].
pub const LONG_WRITE_MINUTES_MIN: usize = 10;
/// The drop of the typical long-write speed that the rule reports: at least 30 % slower [P].
pub const DROP_MIN: f64 = 0.30;

/// A rate in B/s as the user reads it, in MB/s (SI): "480 MB/s", "8.5 MB/s".
fn mb_s(bps: f64) -> String {
    let mb = bps / 1e6;
    if mb >= 10.0 {
        format!("{mb:.0} MB/s")
    } else {
        format!("{mb:.1} MB/s")
    }
}

/// The median of `v` (not empty, finite values).
fn median(v: &mut [f64]) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len().div_euclid(2)).copied()
}

/// A fill level that can be a reading (0 to 1, a little above 1 tolerated as rounding), else `None`: external
/// values are checked before they are compared (AGENTS.md §15).
fn usable_fill(f: Option<f64>) -> Option<f64> {
    f.filter(|f| f.is_finite() && (0.0..=1.05).contains(f))
        .map(|f| f.min(1.0))
}

/// The usable minute rates of a day.
fn usable_rates(d: &DriveDay) -> impl Iterator<Item = f64> + '_ {
    d.long_write_rates
        .iter()
        .copied()
        .filter(|r| r.is_finite() && *r > 0.0)
}

/// The storage medium of a drive, from the inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Medium {
    Ssd,
    Hdd,
    Unknown,
}

/// What the inventory says about the drive of `model`.
struct DriveInfo {
    medium: Medium,
    qlc: bool,
    /// Its drive letters ("C: E:").
    volumes: Option<String>,
    evidence: Vec<Evidence>,
}

fn drive_info(inv: Inv<'_>, telemetry: &Telemetry, model: &str) -> DriveInfo {
    let mut info = DriveInfo {
        medium: Medium::Unknown,
        qlc: false,
        volumes: None,
        evidence: Vec::new(),
    };
    let matching: Vec<String> = inv
        .indices("disk")
        .into_iter()
        .filter(|i| {
            inv.get(&format!("disk.{i}.model"))
                .is_some_and(|m| crate::mapper::same_disk_model(m, model))
        })
        .collect();
    // Two disks of one model have one medium: the class of the first tells it.
    if let Some(first) = matching.first() {
        let class_key = format!("disk.{first}.class");
        if let Some(c) = inv.get(&class_key) {
            info.evidence.push(Evidence::inventory(&class_key, c));
            info.medium = match c {
                "nvme" | "ssd" => Medium::Ssd,
                "hdd" => Medium::Hdd,
                _ => Medium::Unknown,
            };
        }
    }
    // But they cannot tell which disk is which: their letters and NAND types are named only for a single disk.
    if let [i] = matching.as_slice() {
        let vol_key = format!("disk.{i}.volumes");
        if let Some(v) = inv.get(&vol_key) {
            info.evidence.push(Evidence::inventory(&vol_key, v));
            info.volumes = Some(v.to_owned());
        }
        let nand_key = format!("disk.{i}.nand");
        if let Some(n) = inv.get(&nand_key) {
            info.evidence.push(Evidence::inventory(&nand_key, n));
            info.qlc = n.eq_ignore_ascii_case("qlc");
        }
    }
    // Without a class, NVMe health series mean an SSD (as the telemetry names, advisor.md §12.2).
    if info.medium == Medium::Unknown
        && telemetry
            .disks
            .iter()
            .any(|d| d.model == model && d.protocol == DiskProtocol::Nvme)
    {
        info.medium = Medium::Ssd;
        info.evidence.push(Evidence::telemetry(
            &format!("NVMe health series of {model}"),
            "present (an SSD)",
        ));
    }
    info
}

/// 250, 273: whether D11 leaves the drive `model` out, neither judged nor named: every disk of `model` sits on a
/// removable or virtual bus (`disk.<i>.bus`), or the inventory lists disks but none of `model`. The second case is a
/// drive that wrote during the window and is not connected now, such as a USB stick plugged in last week: its bus is
/// no longer in the inventory, so the bus test alone kept it (BC-2952). An inventory without disks leaves every drive
/// in. The models are compared word by word ([`crate::mapper::same_disk_model`]): `model` comes from the drive's
/// entity key, which collapses the whitespace runs the inventory keeps.
fn removable_or_virtual(inv: Inv<'_>, model: &str) -> bool {
    let disks = inv.indices("disk");
    let of_model: Vec<_> = disks
        .iter()
        .filter(|i| {
            inv.get(&format!("disk.{i}.model"))
                .is_some_and(|m| crate::mapper::same_disk_model(m, model))
        })
        .collect();
    if of_model.is_empty() {
        return !disks.is_empty();
    }
    let buses: Vec<&str> = of_model
        .into_iter()
        .filter_map(|i| inv.get(&format!("disk.{i}.bus")))
        .collect();
    !buses.is_empty()
        && buses
            .iter()
            .all(|b| matches!(b.trim(), "usb" | "sd" | "mmc" | "virtual" | "file-backed"))
}

/// Item 383 (T2-29): what a long write is, named where a verdict first says "long writes".
fn long_write() -> String {
    format!(
        "{} or more for at least {} min",
        mb_s(LONG_WRITE_MIN_BPS),
        LONG_WRITE_RUN_MINUTES
    )
}

/// The verdict on one drive.
enum Verdict {
    /// Slower long writes while full: the summary sentence, the drive's name and the highest fill at which its long
    /// writes were fast (item 383, T2-30: the level the step frees space to).
    Slower(String, String, String),
    /// 363: full, with long writes on the full days but none to compare them with (no emptier period, or
    /// too few long writes in it, as when Perfy was installed on a drive that was already full): the sentence and
    /// the drive's name.
    Uncompared(String, String),
    /// Full, but too few long writes on the full days to judge: what is missing.
    Unknown(String),
    /// Nothing to report: the sentence.
    Fine(String),
}

/// The days of `days` that have a usable fill, in day order.
fn filled_days(days: &[DriveDay]) -> Vec<(&DriveDay, f64)> {
    let mut v: Vec<(&DriveDay, f64)> = days
        .iter()
        .filter_map(|d| usable_fill(d.fill).map(|f| (d, f)))
        .collect();
    v.sort_by_key(|(d, _)| d.day);
    v
}

/// One side of the comparison: the minute rates of a set of days, their days and their fill range.
struct Side {
    rates: Vec<f64>,
    days: usize,
    fill_lo: f64,
    fill_hi: f64,
}

impl Side {
    fn of(days: &[(&DriveDay, f64)]) -> Side {
        let mut s = Side {
            rates: Vec::new(),
            days: 0,
            fill_lo: f64::INFINITY,
            fill_hi: f64::NEG_INFINITY,
        };
        for (d, f) in days {
            let before = s.rates.len();
            s.rates.extend(usable_rates(d));
            if s.rates.len() > before {
                s.days = s.days.saturating_add(1);
                s.fill_lo = s.fill_lo.min(*f);
                s.fill_hi = s.fill_hi.max(*f);
            }
        }
        s
    }

    fn minutes(&self) -> usize {
        self.rates.len()
    }

    fn fill_text(&self) -> String {
        let (lo, hi) = (words::pct(self.fill_lo), words::pct(self.fill_hi));
        if lo == hi {
            lo
        } else {
            format!("{lo} to {hi}")
        }
    }

    /// "120 MB/s over 25 min in total on 4 days at 80 % to 85 % full" (item 383, T2-29: the minutes are a total).
    fn text(&self, speed: f64) -> String {
        format!(
            "{} over {} in total on {} at {} full",
            mb_s(speed),
            words::duration(
                u64::try_from(self.minutes())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(60)
            ),
            words::count(self.days, "day", "days"),
            self.fill_text()
        )
    }
}

fn judge(name: &str, w: &DriveWrites, threshold: f64, item: &mut Item) -> Verdict {
    let days = filled_days(&w.days);
    let Some(&(last, last_high)) = days.last() else {
        return Verdict::Unknown(format!("the fill level of {name} is not recorded"));
    };
    let full: Vec<(&DriveDay, f64)> = days
        .iter()
        .copied()
        .filter(|(_, f)| *f >= threshold)
        .collect();
    // 370 (BC-3076): the level now is the latest reading; a day's fill is its highest, so the newest day's would
    // keep a drive freed during the day "full" until the next UTC day. Without a reading in the last 24 h, the
    // newest day's highest, with its date.
    // Item 375 (review F04 of 370): the level's time is stated, as it can be up to 24 h old.
    let latest = w
        .latest_fill
        .and_then(|l| usable_fill(Some(l.fill)).map(|f| (l.at, f)));
    let now_fill = latest.map_or(last_high, |(_, f)| f);
    let at = match latest {
        Some((t, _)) => format!(
            "at the latest readings (the median of the {FILL_LEVEL_MINUTES} min to {})",
            super::date::utc_minute_text(t)
        ),
        None => format!("on {}", Date::of(last.day)),
    };
    item.evidence.push(Evidence::telemetry(
        &format!("disk.fill of {}", w.model),
        format!(
            "{} {at}; at least {} on {} of {}",
            words::pct(now_fill),
            words::pct(threshold),
            words::count(full.len(), "day", "days"),
            words::count(days.len(), "day", "days")
        ),
    ));
    // 432 (BC-3236): a level that is not from the last 24 h names the day it was read.
    let level = match latest {
        Some(_) => format!("{} full", words::pct(now_fill)),
        None => format!("{} full on {}", words::pct(now_fill), Date::of(last.day)),
    };
    if now_fill < threshold {
        return Verdict::Fine(format!("{name} is {level}"));
    }
    if full.len() < FULL_DAYS_MIN {
        // 432 (BC-3236): "a one-off" says the drive was watched long enough for a lasting fill to show. A drive
        // observed on fewer than OBSERVED_DAYS_MIN days cannot tell a one-off from a fill that has just begun.
        if days.len() < OBSERVED_DAYS_MIN {
            item.missing.push(super::words::waiting_for_data(
                &format!(
                    "{} of fill readings of {}",
                    words::count(days.len(), "day", "days"),
                    w.model
                ),
                &words::count(OBSERVED_DAYS_MIN, "day", "days"),
            ));
            return Verdict::Unknown(format!(
                "{name} is {level}, but it was observed on {} only, too few to tell a one-off fill from a lasting \
                 one",
                words::count(days.len(), "day", "days")
            ));
        }
        // A one-off fill (a large copy that was moved again) is not judged.
        return Verdict::Fine(format!(
            "{name} is {level}, but only on {} so far",
            words::count(full.len(), "day", "days")
        ));
    }
    // 364: an emptier day counts before or after the full days, so a drive that was freed and filled again is
    // compared with its emptier period (before: only the days before the first full day counted).
    let emptier: Vec<(&DriveDay, f64)> = days
        .iter()
        .copied()
        .filter(|(_, f)| *f <= threshold - EMPTIER_MARGIN)
        .collect();
    let (mut recent, mut earlier) = (Side::of(&full), Side::of(&emptier));
    let (r_min, e_min) = (recent.minutes(), earlier.minutes());
    // 363: long writes while full and nothing to compare them with: the drive is named with what was measured.
    if r_min >= LONG_WRITE_MINUTES_MIN
        && e_min < LONG_WRITE_MINUTES_MIN
        && let Some(r) = median(&mut recent.rates)
    {
        item.evidence.push(Evidence::telemetry(
            &format!("disk.write.bytes of {}", w.model),
            format!(
                "long writes: median {} over {} min on the full days, {} min on the emptier days",
                mb_s(r),
                r_min,
                e_min
            ),
        ));
        // BC-132 (review of 363): emptier days without any long write say so, not "they lasted 0 s".
        let without = if emptier.is_empty() {
            format!(
                "no day at most {} full was recorded to compare them with",
                words::pct(threshold - EMPTIER_MARGIN)
            )
        } else if e_min == 0 {
            "no long write was recorded on its emptier days to compare them with".to_owned()
        } else {
            format!(
                "while it was emptier they lasted {}, fewer than the {} a comparison needs",
                words::duration(u64::try_from(e_min).unwrap_or(u64::MAX).saturating_mul(60)),
                words::duration(
                    u64::try_from(LONG_WRITE_MINUTES_MIN)
                        .unwrap_or(u64::MAX)
                        .saturating_mul(60)
                )
            )
        };
        return Verdict::Uncompared(
            format!(
                "{name} is {}, and its long writes ({}) ran at a median of {}; {without}",
                level,
                long_write(),
                recent.text(r)
            ),
            name.to_owned(),
        );
    }
    let (Some(r), Some(e)) = (median(&mut recent.rates), median(&mut earlier.rates)) else {
        return Verdict::Unknown(if emptier.is_empty() {
            format!(
                "{name} is {}, and no day at most {} full was recorded to compare its write speed with",
                level,
                words::pct(threshold - EMPTIER_MARGIN)
            )
        } else {
            format!(
                "{name} is {}, and it had no long write ({}) on {} to compare",
                level,
                long_write(),
                if r_min == 0 {
                    "the full days"
                } else {
                    "the emptier days"
                }
            )
        });
    };
    item.evidence.push(Evidence::telemetry(
        &format!("disk.write.bytes of {}", w.model),
        format!(
            "long writes: median {} over {} min on the full days, {} over {} min on the emptier days",
            mb_s(r),
            r_min,
            mb_s(e),
            e_min
        ),
    ));
    if r_min < LONG_WRITE_MINUTES_MIN || e_min < LONG_WRITE_MINUTES_MIN {
        return Verdict::Unknown(format!(
            "{name} is {}, but its long writes ({}) lasted {} while full and {} while emptier, fewer than the \
             {} each side needs",
            level,
            long_write(),
            words::duration(u64::try_from(r_min).unwrap_or(u64::MAX).saturating_mul(60)),
            words::duration(u64::try_from(e_min).unwrap_or(u64::MAX).saturating_mul(60)),
            words::duration(
                u64::try_from(LONG_WRITE_MINUTES_MIN)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(60)
            )
        ));
    }
    if r <= (1.0 - DROP_MIN) * e {
        Verdict::Slower(
            format!(
                "{name} is {}, and its long writes ({}) ran at a median of {}, against {} when it was emptier",
                level,
                long_write(),
                recent.text(r),
                earlier.text(e)
            ),
            name.to_owned(),
            words::pct(earlier.fill_hi),
        )
    } else {
        Verdict::Fine(format!(
            "{name} is {} and its long writes ({}) kept their speed: a median of {}, against {} when it was \
             emptier",
            level,
            long_write(),
            recent.text(r),
            earlier.text(e)
        ))
    }
}

/// D11 over the drives with a stored write rate.
pub fn d11(inv: Inv<'_>, telemetry: &Telemetry) -> Item {
    let mut item = Item::new(RuleId::D11, Check::DayZero, State::InsufficientEvidence, "");
    let mut drives: Vec<&DriveWrites> = telemetry.drive_writes.iter().collect();
    drives.sort_by(|a, b| a.model.cmp(&b.model));
    if drives.is_empty() {
        item.missing
            .push("telemetry disk.write.bytes (the write rate of each drive)".to_owned());
        item.summary = "The write speed of the drives is not stored yet.".to_owned();
        return item;
    }
    let (mut slower, mut uncompared, mut unknown, mut fine) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut ssds, mut hdds, mut no_fill) = (0usize, 0usize, 0usize);
    let mut qlc_threshold = false;
    for w in drives {
        let info = drive_info(inv, telemetry, &w.model);
        // 250 (AR-11): removable and virtual disks (USB, SD, MMC, virtual and file-backed buses) are not judged and not
        // named.
        if removable_or_virtual(inv, &w.model) {
            continue;
        }
        match info.medium {
            Medium::Hdd => {
                hdds = hdds.saturating_add(1);
                item.evidence.extend(info.evidence);
                continue;
            }
            Medium::Unknown => {
                item.notes.push(format!(
                    "Whether {} is an SSD or a hard disk is not known: it is not judged.",
                    w.model
                ));
                continue;
            }
            Medium::Ssd => ssds = ssds.saturating_add(1),
        }
        item.evidence.extend(info.evidence);
        let name = match &info.volumes {
            Some(v) => format!("the {} drive ({v})", w.model),
            None => format!("the {} drive", w.model),
        };
        let threshold = if info.qlc {
            qlc_threshold = true;
            FILL_THRESHOLD_QLC
        } else {
            FILL_THRESHOLD
        };
        // Item 557 (BC-977, BC-3443): the drive's fill level or write readings that could not be read (a stored rollup
        // row or block that does not decode): what they may hold is not known, so no absence is stated from them.
        // Review 557-correctness-2: the drive's own entries ([`DriveWrites::not_read`]), never those of another drive
        // of the same model, and a read of every drive's history that failed whole.
        let unread: Vec<&NotRead> = w
            .not_read
            .iter()
            .chain(
                telemetry
                    .not_read
                    .iter()
                    .filter(|n| n.is_read_error_of_all()),
            )
            .filter(|n| !n.oldest && matches!(n.metric.as_str(), "disk.fill" | "disk.write.bytes"))
            .collect();
        for n in &unread {
            let missing = n.missing();
            if !item.missing.contains(&missing) {
                item.missing.push(missing);
            }
        }
        // Item 558 (BC-3443): a read that failed whole says so, not that the stored data is damaged.
        let why = unread
            .iter()
            .find(|n| !n.is_read_error())
            .or(unread.first())
            .map_or("the stored data is damaged", |n| n.why_unread());
        let not_read =
            format!("some of the fill level or write readings of {name} could not be read ({why})");
        if filled_days(&w.days).is_empty() {
            if unread.is_empty() {
                no_fill = no_fill.saturating_add(1);
            } else {
                unknown.push(not_read);
            }
            continue;
        }
        let verdict = judge(&name, w, threshold, &mut item);
        let verdict = match verdict {
            _ if unread.is_empty() => verdict,
            // A slowdown the readings read show stays: the readings not read may change the speeds, not that the
            // drive was full and wrote slower.
            Verdict::Slower(s, n, fast_at) => {
                item.notes.push(format!(
                    "{}: the speeds compared come from the readings read.",
                    capitalise(&not_read)
                ));
                Verdict::Slower(s, n, fast_at)
            }
            // A drive below the threshold at its latest reading read (passed only when no reading after it may be in
            // the data not read) is not slowed by its fill level, whatever its history holds.
            Verdict::Fine(s)
                if w.latest_fill
                    .and_then(|l| usable_fill(Some(l.fill)))
                    .is_some_and(|f| f < threshold) =>
            {
                Verdict::Fine(s)
            }
            _ => Verdict::Unknown(not_read),
        };
        match verdict {
            Verdict::Slower(s, name, fast_at) => slower.push((s, name, fast_at)),
            Verdict::Uncompared(s, name) => uncompared.push((s, name)),
            Verdict::Unknown(s) => unknown.push(s),
            Verdict::Fine(s) => fine.push(s),
        }
    }
    if ssds == 0 {
        item.state = if hdds > 0 {
            State::NotApplicable
        } else {
            State::InsufficientEvidence
        };
        item.confidence = (hdds > 0).then_some(ConfidenceClass::High);
        item.why = (hdds > 0).then(|| "the class of each drive is read from Windows".to_owned());
        item.summary = if hdds > 0 {
            "No SSD with a stored write speed: hard disks are not judged by this check.".to_owned()
        } else {
            item.missing
                .push("inventory disk.<i>.class (whether each drive is an SSD)".to_owned());
            "Whether the drives are SSDs is not known.".to_owned()
        };
        return item;
    }
    if no_fill > 0 {
        item.missing.push(
            "telemetry disk.fill (the fill level of each drive, recorded every minute)".to_owned(),
        );
    }
    let threshold_text = if qlc_threshold {
        format!(
            "{} ({} on a QLC drive)",
            words::pct(FILL_THRESHOLD),
            words::pct(FILL_THRESHOLD_QLC)
        )
    } else {
        words::pct(FILL_THRESHOLD)
    };
    // Item 383 (T2-30): one step per drive, named; a measured slowdown frees space down to the level at which the
    // drive's long writes were fast, since just below the threshold may not bring that speed back.
    const WAYS: &str = "delete what you no longer need, empty the Recycle Bin, or move large files (games, videos, \
         archives) to another drive";
    let keep = "Keep large copies and downloads on a drive with more free space.".to_owned();
    if !slower.is_empty() {
        item.state = State::Advised;
        item.confidence = Some(ConfidenceClass::Medium);
        let texts: Vec<&str> = slower.iter().map(|(s, _, _)| s.as_str()).collect();
        let mut s = capitalise(&texts.join("; "));
        // Item 383 (T2-28): most SSDs, not every one (some keep a cache of fixed size); reads do not change.
        s.push_str(
            ": most SSDs write fast into a cache kept in their free space, and that cache shrinks as the drive \
             fills, so long writes fall to the slower speed of the flash. Freeing space should bring long writes \
             back toward their earlier speed; short writes and reads are not affected.",
        );
        item.summary = s;
        item.why = Some(RECORDED.to_owned());
        item.actions = slower
            .iter()
            .map(|(_, name, fast_at)| {
                format!(
                    "Free space on {name} until it is at most {fast_at} full, the level at which its long writes \
                     were fast: {WAYS}."
                )
            })
            .collect();
        item.actions.push(keep);
        // Item 410 (BC-3148): the ceiling says its kind: the emptier side's speed was measured here.
        item.ceiling = Some(
            "Long writes at most as fast as they were when the drive was emptier, an upper bound measured on this \
             PC; reads do not change."
                .to_owned(),
        );
        // 363: a full drive with nothing to compare is named too, as a note under the measured slowdown.
        for (s, _) in &uncompared {
            item.notes.push(format!(
                "{}: no slowdown could be measured on it, but the same advice may apply.",
                capitalise(s)
            ));
        }
    } else if !uncompared.is_empty() {
        // 363: a drive that has been full since Perfy has recorded it (installed on a full drive) never has an
        // emptier side; the advice rests on how most TLC and QLC SSDs work, with low confidence.
        item.state = State::Advised;
        item.confidence = Some(ConfidenceClass::Low);
        let texts: Vec<&str> = uncompared.iter().map(|(s, _)| s.as_str()).collect();
        let mut s = capitalise(&texts.join("; "));
        s.push_str(
            ": most TLC and QLC SSDs write fast into a cache they keep in their free space, and that cache shrinks \
             as the drive fills, so long writes on a nearly full drive can fall to the slower speed of their flash. \
             Freeing space may make long writes faster; short writes and reads are not affected.",
        );
        item.summary = s;
        // BC-132 (review of 363): true for no emptier day, emptier days without a long write and too few minutes.
        item.why = Some(
            "no slowdown was measured, because there were not enough long writes while the drive was emptier to \
             compare with, and some SSDs keep a cache of fixed size that free space does not change"
                .to_owned(),
        );
        item.actions = uncompared
            .iter()
            .map(|(_, name)| {
                format!("Free space on {name} until it is below {threshold_text} full: {WAYS}.")
            })
            .collect();
        item.actions.push(keep);
        // Item 410 (BC-3148): nothing was measured to compare, so the ceiling says it is an estimate.
        item.ceiling = Some(
            "Long writes that keep the speed of the drive's cache for longer, an estimate from how most TLC and QLC \
             SSDs work, not a speed measured on this drive; reads do not change."
                .to_owned(),
        );
    } else if !unknown.is_empty() {
        // Item 383 (T2-43): a drive that was judged fine is not put under "cannot be judged".
        item.summary = format!(
            "{}: the slowdown of a nearly full SSD cannot be judged yet.",
            capitalise(&unknown.join("; "))
        );
        if !fine.is_empty() {
            item.summary.push_str(&format!(
                " {}: no slowdown from the fill level.",
                capitalise(&fine.join("; "))
            ));
        }
    } else if !fine.is_empty() {
        item.state = State::Ok;
        // 250: "no slowdown" rests on the same readings as "slowdown", so the same confidence.
        item.confidence = Some(ConfidenceClass::Medium);
        item.why = Some(RECORDED.to_owned());
        item.summary = format!(
            "{}: no slowdown from the fill level (checked above {threshold_text} full).",
            capitalise(&fine.join("; "))
        );
    } else {
        item.summary =
            "No fill level of the SSDs is stored, so their write speed cannot be compared with an emptier \
             state."
                .to_owned();
    }
    item
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
#[path = "ssd_tests.rs"]
mod tests;
