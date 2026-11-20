//! D11 inputs (SSD-FILL, DEC-147; advisor.md D11): per physical disk with a `disk.write.bytes` series, keyed by its
//! entity (two disks of one model are two drives; only the model is passed, never the serial), per UTC day of the
//! last [`DRIVE_DAYS`] days, the day's highest `disk.fill` and the per-minute rates of its long writes.
//!
//! - The fill level is one envelope of the disk's `disk.fill` series over the window in one column per UTC day (the
//!   column's maximum). The level the drive is at is the newest reading of the 24 h before the evaluation time
//!   ([`DriveWrites::latest_fill`], item 370).
//! - The long writes of a day with a usable fill level are read as per-minute envelopes of `disk.write.bytes` (1 440
//!   columns on the 1-min rollups): a minute counts when it holds a sample for every second ([`Column::count`]) and
//!   its minimum is at least [`LONG_WRITE_MIN_BPS`], in a run of at least [`LONG_WRITE_RUN_MINUTES`] such minutes;
//!   its rate is the minute's mean. A day served only by hour rollups has no minutes and gives no rates.
//! - BOUND (BC-975): at most [`DRIVE_WRITE_DAYS_MAX`] days of write minutes over all drives, newest first; the
//!   write data of a drive the inventory names a hard disk is not read (D11 leaves hard disks out). The job's
//!   interrupt is checked before every read.

use crate::advice_cmd::{checkpoint, disk_model};
use perfy_analyze::advice::inputs::{
    DriveDay, DriveWrites, LONG_WRITE_MIN_BPS, LONG_WRITE_RUN_MINUTES,
};
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::m4::Column;
use perfy_store::query::Tier;
use perfy_store::view::StoreView;

/// D11: UTC days of fill level and write history read per drive (the newest is today).
pub const DRIVE_DAYS: i64 = 90;
/// D11 (BOUND): days of per-minute write envelopes read over all drives, the newest first.
pub const DRIVE_WRITE_DAYS_MAX: usize = 180;
/// D11 (FILL-HARDEN, N2-review-2026-10-14-fill I2): drives whose history is read, in (model, entity) order, as many
/// as the disk numbers the providers open (`MAX_DISK_NUMBER`); the others are passed without days and counted.
pub const DRIVES_MAX: usize = 64;

const DAY_US: i64 = 86_400_000_000;
const MINUTE_US: i64 = 60_000_000;
/// Columns of a day's per-minute envelope.
const DAY_MINUTES: u32 = 1_440;
/// A fill level that can be a reading (the rule checks it again, AGENTS.md §15).
const FILL_MAX: f64 = 1.05;

/// What the D11 read gave.
#[derive(Debug, Default)]
pub struct DriveRead {
    pub drives: Vec<DriveWrites>,
    /// Drive-days with a recorded fill level.
    pub fill_days: usize,
    /// Drive-days whose write minutes were read.
    pub write_days: usize,
    /// Drive-days with a fill level whose write minutes were not read ([`DRIVE_WRITE_DAYS_MAX`]).
    pub not_read: usize,
    /// Drives beyond [`DRIVES_MAX`], passed without days.
    pub drives_not_read: usize,
    /// FILL-HARDEN (I3): the drives whose history a store error stopped, passed without days (the others keep
    /// theirs), as "<model>: <error>", in drive order.
    pub errors: Vec<String>,
}

/// The drives with a `disk.write.bytes` series, one per entity, in (model, entity) order, without days: what D11
/// gets when the history cannot be read.
pub fn listed(entries: &[SeriesEntry]) -> Vec<(String, &str)> {
    let mut v: Vec<(String, &str)> = entries
        .iter()
        .filter(|e| e.metric == "disk.write.bytes")
        .filter_map(|e| disk_model(&e.entity).map(|m| (m, e.entity.as_str())))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The minute rates (B/s) of the long writes of one day's per-minute envelope: minutes with `per_minute` samples
/// or more whose minimum is at least [`LONG_WRITE_MIN_BPS`], in runs of at least [`LONG_WRITE_RUN_MINUTES`]
/// consecutive columns; each minute's mean.
pub fn long_write_rates(columns: &[Column], per_minute: u64) -> Vec<f64> {
    let mut out = Vec::new();
    let mut run: Vec<f64> = Vec::new();
    let mut last: Option<u32> = None;
    let run_min = usize::try_from(LONG_WRITE_RUN_MINUTES).unwrap_or(usize::MAX);
    let close = |run: &mut Vec<f64>, out: &mut Vec<f64>| {
        if run.len() >= run_min {
            out.append(run);
        }
        run.clear();
    };
    for c in columns {
        let long = per_minute > 0
            && c.count >= per_minute
            && c.min.is_finite()
            && c.mean.is_finite()
            && c.min >= LONG_WRITE_MIN_BPS
            && c.mean >= c.min;
        let follows = last.is_some_and(|l| l.checked_add(1) == Some(c.index));
        if !long || !follows {
            close(&mut run, &mut out);
        }
        if long {
            run.push(c.mean);
            last = Some(c.index);
        } else {
            last = None;
        }
    }
    close(&mut run, &mut out);
    out
}

/// Whether the inventory names every disk of `model` a hard disk (its write data is then not read). `model` comes from
/// the drive's entity key, compared word by word with `disk.N.model` (`perfy_analyze::mapper::same_disk_model`,
/// BC-2952).
fn hard_disk(inventory: Option<&Snapshot>, model: &str) -> bool {
    let Some(s) = inventory else {
        return false;
    };
    let count = s
        .get("disk.count")
        .and_then(|c| c.parse::<usize>().ok())
        .unwrap_or(0)
        .min(64);
    let classes: Vec<&str> = (0..count)
        .filter(|i| {
            s.get(&format!("disk.{i}.model"))
                .is_some_and(|m| perfy_analyze::mapper::same_disk_model(m, model))
        })
        .filter_map(|i| s.get(&format!("disk.{i}.class")))
        .collect();
    !classes.is_empty() && classes.iter().all(|c| *c == "hdd")
}

/// The highest `disk.fill` of each UTC day `first..first + days` (day numbers), as (day start µs, fill).
fn day_fills(
    view: &StoreView,
    e: &SeriesEntry,
    first: i64,
    days: i64,
) -> Result<Vec<(i64, f64)>, String> {
    let from = first.saturating_mul(DAY_US);
    let to = from.saturating_add(days.saturating_mul(DAY_US));
    let px = u32::try_from(days).map_err(|_| "D11: too many days".to_owned())?;
    let r = view
        .query_series(
            e.id,
            Timestamp::from_micros(from),
            Timestamp::from_micros(to),
            px,
        )
        .map_err(|e| format!("disk.fill: {e}"))?;
    Ok(r.columns
        .iter()
        .filter(|c| c.max.is_finite())
        .map(|c| {
            (
                from.saturating_add(i64::from(c.index).saturating_mul(DAY_US)),
                c.max,
            )
        })
        .collect())
}

/// 370 (BC-3076): the newest `disk.fill` reading of the 24 h before `now`, the level the drive is at (a day's fill is
/// its highest). One column per minute keeps the query on raw samples (raw retention is 30 days), the open block
/// included, and the window ends at `now`, so an evaluation as of a past time takes no later reading. `None` when
/// the window holds no reading.
fn latest_fill(view: &StoreView, e: &SeriesEntry, now: Timestamp) -> Result<Option<f64>, String> {
    let from = Timestamp::from_micros(now.micros().saturating_sub(DAY_US));
    let r = view
        .query_series(e.id, from, now, DAY_MINUTES)
        .map_err(|e| format!("disk.fill: {e}"))?;
    Ok(r.columns
        .iter()
        .filter(|c| c.last.is_finite())
        .max_by_key(|c| c.index)
        .map(|c| c.last))
}

/// The long-write minute rates of the UTC day starting at `day` (µs).
fn day_rates(view: &StoreView, e: &SeriesEntry, day: i64) -> Result<Vec<f64>, String> {
    let r = view
        .query_series(
            e.id,
            Timestamp::from_micros(day),
            Timestamp::from_micros(day.saturating_add(DAY_US)),
            DAY_MINUTES,
        )
        .map_err(|e| format!("disk.write.bytes: {e}"))?;
    if r.tier == Tier::L2 || r.period_us <= 0 {
        return Ok(Vec::new());
    }
    let per_minute = u64::try_from(MINUTE_US.div_euclid(r.period_us)).unwrap_or(0);
    Ok(long_write_rates(&r.columns, per_minute))
}

/// D11's drives and days as of `now` ([`DriveRead`]).
pub fn drive_writes(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
) -> Result<DriveRead, String> {
    read_drives(
        view,
        entries,
        inventory,
        now,
        (DRIVES_MAX, DRIVE_WRITE_DAYS_MAX),
    )
}

/// One drive of a D11 read: its write series, whether its writes are read, its write-day reads, and the store error
/// that stopped its history.
struct Drive<'a> {
    writes: Option<&'a SeriesEntry>,
    read_writes: bool,
    write_days: usize,
    error: Option<String>,
}

/// [`drive_writes`] with the history of at most `max_drives` drives and at most `max_days` day reads of write
/// minutes. FILL-HARDEN (I3, AGENTS.md §15): a store error on one drive leaves that drive without days and is
/// named; the other drives keep theirs. An interrupted job still ends the read.
fn read_drives(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
    (max_drives, max_days): (usize, usize),
) -> Result<DriveRead, String> {
    let last = now.micros().div_euclid(DAY_US);
    let first = last.saturating_sub(DRIVE_DAYS.saturating_sub(1));
    let mut read = DriveRead::default();
    // Per drive of `read.drives`, in the same order.
    let mut drives: Vec<Drive> = Vec::new();
    for (model, entity) in listed(entries) {
        let Some(writes) = entries
            .iter()
            .find(|e| e.metric == "disk.write.bytes" && e.entity == entity)
        else {
            continue;
        };
        let mut drive = Drive {
            writes: None,
            read_writes: false,
            write_days: 0,
            error: None,
        };
        let (mut fills, mut latest) = (Vec::new(), None);
        if drives.len() >= max_drives {
            read.drives_not_read = read.drives_not_read.saturating_add(1);
        } else {
            drive.writes = Some(writes);
            drive.read_writes = !hard_disk(inventory, &model);
            if let Some(f) = entries
                .iter()
                .find(|e| e.metric == "disk.fill" && e.entity == entity)
            {
                checkpoint()?;
                match crate::advice_cmd::optional(day_fills(view, f, first, DRIVE_DAYS))? {
                    Ok(f) => fills = f,
                    Err(e) => drive.error = Some(e),
                }
                if drive.error.is_none() {
                    checkpoint()?;
                    match crate::advice_cmd::optional(latest_fill(view, f, now))? {
                        Ok(l) => latest = l,
                        Err(e) => drive.error = Some(e),
                    }
                }
            }
        }
        drives.push(drive);
        read.drives.push(DriveWrites {
            model,
            days: fills
                .into_iter()
                .map(|(d, f)| DriveDay {
                    day: Timestamp::from_micros(d),
                    fill: Some(f),
                    long_write_rates: Vec::new(),
                })
                .collect(),
            latest_fill: latest,
        });
    }
    // BOUND: the newest drive-days with a usable fill level first, as (day start µs, drive, day).
    let mut wanted: Vec<(i64, usize, usize)> = Vec::new();
    for (i, (drive, d)) in read.drives.iter().zip(&drives).enumerate() {
        if !d.read_writes || d.error.is_some() {
            continue;
        }
        for (j, day) in drive.days.iter().enumerate() {
            if day.fill.is_some_and(|f| (0.0..=FILL_MAX).contains(&f)) {
                wanted.push((day.day.micros(), i, j));
            }
        }
    }
    wanted.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    read.not_read = wanted.len().saturating_sub(max_days);
    for (day, i, j) in wanted.into_iter().take(max_days) {
        checkpoint()?;
        let Some(drive) = drives.get_mut(i).filter(|d| d.error.is_none()) else {
            continue;
        };
        let Some(writes) = drive.writes else {
            continue;
        };
        match crate::advice_cmd::optional(day_rates(view, writes, day))? {
            Ok(rates) => {
                if let Some(d) = read.drives.get_mut(i).and_then(|w| w.days.get_mut(j)) {
                    d.long_write_rates = rates;
                }
                drive.write_days = drive.write_days.saturating_add(1);
            }
            Err(e) => drive.error = Some(e),
        }
    }
    for (w, d) in read.drives.iter_mut().zip(&drives) {
        match &d.error {
            Some(e) => {
                w.days.clear();
                w.latest_fill = None;
                read.errors.push(format!("{}: {e}", w.model));
            }
            None => {
                read.fill_days = read.fill_days.saturating_add(w.days.len());
                read.write_days = read.write_days.saturating_add(d.write_days);
            }
        }
    }
    Ok(read)
}

#[cfg(test)]
#[path = "advice_drive_tests.rs"]
mod tests;
