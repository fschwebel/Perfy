//! D11 inputs (SSD-FILL, DEC-147; advisor.md D11): per physical disk with a `disk.write.bytes` series, keyed by its
//! entity (two disks of one model are two drives; only the model is passed, never the serial), per UTC day of the
//! last [`DRIVE_DAYS`] days, the day's highest `disk.fill` and the per-minute rates of its long writes.
//!
//! - The fill level is one envelope of the disk's `disk.fill` series over the window in one column per UTC day (the
//!   column's maximum), the newest day up to the evaluation time only (item 375). The level the drive is at is the
//!   median of its raw readings of the [`FILL_LEVEL_MINUTES`] up to its newest reading of the 24 h before the
//!   evaluation time, with that reading's minute ([`DriveWrites::latest_fill`], items 370 and 375).
//! - The long writes of a day with a usable fill level are read as per-minute envelopes of `disk.write.bytes` (1 440
//!   columns on the 1-min rollups): a minute counts when it holds a sample for every second ([`Column::count`]) and
//!   its minimum is at least [`LONG_WRITE_MIN_BPS`], in a run of at least [`LONG_WRITE_RUN_MINUTES`] such minutes;
//!   its rate is the minute's mean. A day served only by hour rollups has no minutes and gives no rates.
//! - BOUND (BC-975): at most [`DRIVE_WRITE_DAYS_MAX`] days of write minutes over all drives, newest first; the
//!   write data of a drive the inventory names a hard disk is not read (D11 leaves hard disks out). The job's
//!   interrupt is checked before every read.

use crate::advice_cmd::{checkpoint, disk_model};
use perfy_analyze::advice::inputs::{
    DriveDay, DriveWrites, FILL_LEVEL_MINUTES, LONG_WRITE_MIN_BPS, LONG_WRITE_RUN_MINUTES,
    LatestFill,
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
    /// Item 375 (review F02 of 370): the drives whose latest level a store error stopped, as "<model>: <error>", in
    /// drive order; they keep their days, and the rule takes the newest day's highest, dated.
    pub latest_errors: Vec<String>,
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

/// The highest `disk.fill` of each UTC day `first..first + days` (day numbers), as (day start µs, fill). Item 375
/// (review F07 of 370): the newest day is read up to `now` only, so an evaluation as of a past time takes none of
/// that day's later readings; the days before it are whole.
fn day_fills(
    view: &StoreView,
    e: &SeriesEntry,
    first: i64,
    days: i64,
    now: Timestamp,
) -> Result<Vec<(i64, f64)>, String> {
    let from = first.saturating_mul(DAY_US);
    let newest = from.saturating_add(days.saturating_sub(1).saturating_mul(DAY_US));
    // Review F08 of 375: the interrupt is checked before each read.
    let query = |start: i64, end: i64, px: u32| -> Result<Vec<Column>, String> {
        checkpoint()?;
        view.query_series(
            e.id,
            Timestamp::from_micros(start),
            Timestamp::from_micros(end),
            px,
        )
        .map(|r| r.columns)
        .map_err(|e| format!("disk.fill: {e}"))
    };
    let mut out = Vec::new();
    if days > 1 {
        let px =
            u32::try_from(days.saturating_sub(1)).map_err(|_| "D11: too many days".to_owned())?;
        out.extend(
            query(from, newest, px)?
                .iter()
                .filter(|c| c.max.is_finite())
                .map(|c| {
                    (
                        from.saturating_add(i64::from(c.index).saturating_mul(DAY_US)),
                        c.max,
                    )
                }),
        );
    }
    // Review F03 of 375: the part-day in one column per minute (raw samples within raw retention), so its highest
    // stops at `now`; one column read the hour rollups, whose bucket holding `now` runs past it.
    let end = now.micros().min(newest.saturating_add(DAY_US));
    if end > newest {
        let minutes = end
            .saturating_sub(newest)
            .saturating_add(MINUTE_US - 1)
            .div_euclid(MINUTE_US);
        let px = u32::try_from(minutes)
            .unwrap_or(DAY_MINUTES)
            .clamp(1, DAY_MINUTES);
        let highest = query(newest, end, px)?
            .iter()
            .map(|c| c.max)
            .filter(|m| m.is_finite())
            .reduce(f64::max);
        out.extend(highest.map(|h| (newest, h)));
    }
    Ok(out)
}

/// 370 (BC-3076): the level the drive is at ([`LatestFill`]; a day's fill is its highest), from the `disk.fill`
/// readings of the 24 h before the minute of `now` in one column per UTC minute, the open block included; the
/// window ends there, so an evaluation as of a past time takes no later reading. Item 375 (review of 370): the median of the readings of
/// the [`FILL_LEVEL_MINUTES`] up to the newest one, so one odd reading does not decide (F06), with the minute of the
/// newest (F04); from raw samples only, as past raw retention a column's last is a rollup bucket's mean (F05).
/// `None` when the window holds no raw reading.
fn latest_fill(
    view: &StoreView,
    e: &SeriesEntry,
    now: Timestamp,
) -> Result<Option<LatestFill>, String> {
    // Review F05 of 375: the window ends at the start of the minute of `now`, so its 1 440 columns are UTC minutes and
    // the stated minute is the newest reading's (a reading of the current partial minute waits for the next run).
    let to = Timestamp::from_micros(now.micros().div_euclid(MINUTE_US).saturating_mul(MINUTE_US));
    let from = Timestamp::from_micros(to.micros().saturating_sub(DAY_US));
    let r = view
        .query_series(e.id, from, to, DAY_MINUTES)
        .map_err(|e| format!("disk.fill (latest): {e}"))?;
    if r.tier != Tier::Raw {
        return Ok(None);
    }
    let readings: Vec<(u32, f64)> = r
        .columns
        .iter()
        .filter(|c| c.last.is_finite())
        .map(|c| (c.index, c.last))
        .collect();
    let Some(newest) = readings.iter().map(|(i, _)| *i).max() else {
        return Ok(None);
    };
    let oldest = newest.saturating_sub(FILL_LEVEL_MINUTES.saturating_sub(1));
    let mut recent: Vec<f64> = readings
        .iter()
        .filter(|(i, _)| *i >= oldest)
        .map(|(_, f)| *f)
        .collect();
    recent.sort_by(f64::total_cmp);
    // Review F04 of 375: the lower middle of an even count, so of two readings one high one does not keep a freed
    // drive judged full.
    Ok(recent
        .get(recent.len().saturating_sub(1) / 2)
        .map(|&fill| LatestFill {
            at: Timestamp::from_micros(
                from.micros()
                    .saturating_add(i64::from(newest).saturating_mul(MINUTE_US)),
            ),
            fill,
        }))
}

/// The long-write minute rates of the UTC day starting at `day` (µs). Item 375 (review F07 of 370): the minutes that
/// start at `now` or later are left out, so an evaluation as of a past time takes no later write (a minute that
/// straddles `now` counts).
fn day_rates(
    view: &StoreView,
    e: &SeriesEntry,
    day: i64,
    now: Timestamp,
) -> Result<Vec<f64>, String> {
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
    let before: Vec<Column> = r
        .columns
        .into_iter()
        .filter(|c| day.saturating_add(i64::from(c.index).saturating_mul(MINUTE_US)) < now.micros())
        .collect();
    Ok(long_write_rates(&before, per_minute))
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
    /// The store error of its latest-level read (review F06 of 375: named only while its days are kept).
    latest_error: Option<String>,
}

/// The read of a drive's latest level ([`latest_fill`]; a test seam).
type LatestRead = dyn Fn(&StoreView, &SeriesEntry, Timestamp) -> Result<Option<LatestFill>, String>;

/// [`drive_writes`] with the history of at most `max_drives` drives and at most `max_days` day reads of write
/// minutes. FILL-HARDEN (I3, AGENTS.md §15): a store error on one drive leaves that drive without days and is
/// named; the other drives keep theirs. An interrupted job still ends the read.
fn read_drives(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
    bounds: (usize, usize),
) -> Result<DriveRead, String> {
    read_drives_with(view, entries, inventory, now, bounds, &latest_fill)
}

/// [`read_drives`] with the latest-level read `latest`. Item 375 (review F02 of 370): a store error on that read
/// leaves the drive its days and is named apart ([`DriveRead::latest_errors`]).
fn read_drives_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
    (max_drives, max_days): (usize, usize),
    latest: &LatestRead,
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
            latest_error: None,
        };
        let (mut fills, mut latest_level) = (Vec::new(), None);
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
                match crate::advice_cmd::optional(day_fills(view, f, first, DRIVE_DAYS, now))? {
                    Ok(f) => fills = f,
                    Err(e) => drive.error = Some(e),
                }
                if drive.error.is_none() {
                    checkpoint()?;
                    match crate::advice_cmd::optional(latest(view, f, now))? {
                        Ok(l) => latest_level = l,
                        Err(e) => drive.latest_error = Some(e),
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
            latest_fill: latest_level,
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
        match crate::advice_cmd::optional(day_rates(view, writes, day, now))? {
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
                if let Some(e) = &d.latest_error {
                    read.latest_errors.push(format!("{}: {e}", w.model));
                }
            }
        }
    }
    Ok(read)
}

#[cfg(test)]
#[path = "advice_drive_tests.rs"]
mod tests;
