//! D16 drive health (item 410, gap G-02 of the coverage catalogue; advisor.md §3 D16): the health readings each drive
//! reports and Perfy stores (sensors.md §6.2), read by no rule before. A drive whose error counts rose in the last
//! [`D16_RISE_DAYS`] days, that reports a critical warning, or that has used its rated endurance gets the step to back
//! up its data first, then to run its maker's diagnostic tool.
//!
//! Inputs ([`DriveHealth`], `perfy-collector` `advice_cmd::drive_health`): per physical disk (the model of its entity
//! key; the serial is never passed), the lifetime counts SMART 5 (`disk.reallocated`), 197 (`disk.pending`) and 198
//! (`disk.uncorrectable`) of a SATA drive and the media errors (`disk.media_errors`) of an NVMe drive, each with its
//! rises of the last [`D16_RISE_DAYS`] days as D6 counts its link errors; and the latest critical warning
//! (`disk.critical_warning`), available spare (`disk.spare`) and percentage used (`disk.wear`) of that window.
//!
//! Sources of the thresholds (read 2026-11-22):
//! - The NVMe critical warning bits, the available spare threshold, the percentage used and the media errors:
//!   Microsoft, "NVME_HEALTH_INFO_LOG" (Win32 API reference, nvme.h, 2021-02-19), which documents the NVM Express
//!   SMART / Health Information log: bit 0 "the available spare space has fallen below the threshold", bit 2 "the NVM
//!   subsystem reliability has been degraded due to significant media related errors or any internal error", bit 3
//!   "the media has been placed in read only mode", bit 4 "the volatile memory backup device has failed"; bit 1 is a
//!   temperature above or below a threshold; the bits "represent the current associated state and are not
//!   persistent"; a percentage used of 100 "indicates that the estimated endurance ... has been consumed, but may not
//!   indicate an NVM subsystem failure"; media errors count "occurrences where the controller detected an
//!   unrecovered data integrity error". The ATA Percentage Used Endurance Indicator (Device Statistics page 7) has
//!   the same meaning.
//! - SMART 5, 197 and 198: Backblaze, "What S.M.A.R.T. Hard Drive Errors Actually Tell Us About Failures" (blog,
//!   October 2016): with SMART 187 and 188 they are the five counts Backblaze uses; "When the RAW value for one of
//!   these five attributes is greater than zero, we have a reason to investigate"; one of them was above zero on
//!   76.7 % of the failed drives and on 4.2 % of the operational ones. A count that rose while Perfy recorded is
//!   that reason, current; a count that has not risen in the window is watched.
//! - The steps: back up first, then the drive maker's diagnostic tool, which decides on the drive (the makers'
//!   support sites publish one for their drives); Perfy names no product.

use super::date::{Date, utc_minute_text};
use super::inputs::{CounterSpan, DiskProtocol, NotRead, Telemetry};
use super::rules::Inv;
use super::words;
use super::{Check, Evidence, Item, RuleId, Severity, State};
use crate::label::ConfidenceClass;
use perfy_model::time::Timestamp;

/// D16: the rises of a drive's error counts are counted over this many days before the evaluation, as D6 counts the
/// rises of its link errors (`rules::D6_RISE_DAYS`): the advice ends this long after the last rise.
pub const D16_RISE_DAYS: i64 = 30;

/// D16 (432, BC-3236): seconds of readings of an error count before D16 says that none rose: one day. A count is read
/// every minute, but it rises when the drive meets an error while it is used, and a day is the shortest span that
/// holds a normal pattern of use (a session of work, a night idle); the pending and uncorrectable counts can also
/// fall back to 0, so a count at 0 now does not say that it was 0 throughout. Below it the item still says what is
/// known at once, the warning bits and the endurance now, and waits for the rest [P].
pub const D16_OBSERVED_MIN_SECONDS: u64 = 86_400;

/// NVMe critical warning bit 0: the available spare fell below its threshold.
const SPARE_LOW: u32 = 0x01;
/// Bit 1: a temperature above an over-temperature threshold or below an under-temperature one.
const TEMPERATURE: u32 = 0x02;
/// Bit 2: the NVM subsystem's reliability is degraded.
const RELIABILITY: u32 = 0x04;
/// Bit 3: the media is read-only.
const READ_ONLY: u32 = 0x08;
/// Bit 4: the volatile memory backup device failed.
const BACKUP_FAILED: u32 = 0x10;
/// Counts below 2^53, where a stored `f64` is still exact, can be readings.
const COUNT_MAX: u64 = 9_007_199_254_740_992;
/// The bits that concern the drive's health, with what each means for the user.
const HEALTH_BITS: [(u32, &str); 4] = [
    (
        SPARE_LOW,
        "its spare capacity, which replaces worn-out blocks, has fallen below the threshold its maker set",
    ),
    (
        RELIABILITY,
        "its reliability is degraded by media errors or an internal error",
    ),
    (READ_ONLY, "it has made its storage read-only"),
    (
        BACKUP_FAILED,
        "the backup of its volatile memory has failed",
    ),
];

/// The certainty reason of a verdict.
const READ: &str = "the error counts and warnings are read from the drives themselves";

/// One state reading of a drive: when it was taken and its value as stored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HealthReading {
    pub at: Timestamp,
    pub value: f64,
}

/// The health readings of one physical disk over the last [`D16_RISE_DAYS`] days (sensors.md §6.2). The counts span
/// every kept reading (`CounterSpan::first` is the oldest kept, `rises` those of the window, as for D6); the states
/// are the latest reading of the window. `None`: no such series, or no usable reading in the window.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveHealth {
    /// The model part of the disk's entity key `disk/<model>/<serial>`; never the serial.
    pub model: String,
    pub protocol: DiskProtocol,
    /// SATA: SMART 5, reallocated sectors (`disk.reallocated`).
    pub reallocated: Option<CounterSpan>,
    /// SATA: SMART 197, sectors pending reallocation (`disk.pending`).
    pub pending: Option<CounterSpan>,
    /// SATA: SMART 198, offline uncorrectable sectors (`disk.uncorrectable`).
    pub uncorrectable: Option<CounterSpan>,
    /// NVMe: media and data integrity errors (`disk.media_errors`).
    pub media_errors: Option<CounterSpan>,
    /// NVMe: the critical warning byte (`disk.critical_warning`), latest.
    pub critical_warning: Option<HealthReading>,
    /// NVMe: the available spare, 0 to 1 (`disk.spare`), latest.
    pub spare: Option<HealthReading>,
    /// NVMe and SATA SSDs: the share of the rated endurance used (`disk.wear`, 1 = 100 %, up to 2.55), latest.
    pub wear: Option<HealthReading>,
}

impl DriveHealth {
    /// A drive without readings.
    pub fn new(model: &str, protocol: DiskProtocol) -> DriveHealth {
        DriveHealth {
            model: model.to_owned(),
            protocol,
            reallocated: None,
            pending: None,
            uncorrectable: None,
            media_errors: None,
            critical_warning: None,
            spare: None,
            wear: None,
        }
    }

    /// The counts it reports, with what each counts.
    fn counts(&self) -> [(Count, Option<&CounterSpan>); 4] {
        [
            (Count::Reallocated, self.reallocated.as_ref()),
            (Count::Pending, self.pending.as_ref()),
            (Count::Uncorrectable, self.uncorrectable.as_ref()),
            (Count::MediaErrors, self.media_errors.as_ref()),
        ]
    }
}

/// The error counts D16 reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Count {
    Reallocated,
    Pending,
    Uncorrectable,
    MediaErrors,
}

impl Count {
    fn series(self) -> &'static str {
        match self {
            Count::Reallocated => "disk.reallocated",
            Count::Pending => "disk.pending",
            Count::Uncorrectable => "disk.uncorrectable",
            Count::MediaErrors => "disk.media_errors",
        }
    }

    /// The count in plain words, with what it counts.
    fn name(self) -> &'static str {
        match self {
            Count::Reallocated => {
                "the count of reallocated sectors (sectors the drive replaced with spare ones after errors)"
            }
            Count::Pending => {
                "the count of pending sectors (sectors the drive could not read and waits to replace)"
            }
            Count::Uncorrectable => {
                "the count of uncorrectable sectors (sectors the drive could not read in its own scan)"
            }
            Count::MediaErrors => {
                "the count of media errors (data the drive could not read back correctly)"
            }
        }
    }

    /// Why a rise matters, after a colon.
    fn why(self) -> &'static str {
        match self {
            Count::MediaErrors => {
                "each one is data the drive could not recover, as the NVMe specification defines this count"
            }
            _ => {
                "Backblaze, which records the health of many thousands of its hard disks, found one of five such \
                 error counts, this one among them, above zero on 77 % of its drives that failed and on 4 % of those \
                 still working"
            }
        }
    }
}

/// A count that can be a reading ([`COUNT_MAX`]).
fn usable_count(n: u64) -> bool {
    n < COUNT_MAX
}

/// The critical warning byte as bits, when it can be a reading (an integer from 0 to 255).
fn warning_bits(r: &HealthReading) -> Option<u32> {
    let v = r.value;
    (v.is_finite() && (0.0..=255.0).contains(&v) && v.fract() == 0.0).then_some(v as u32)
}

/// A share from 0 to `max`, when it can be a reading.
fn share(r: &HealthReading, max: f64) -> Option<f64> {
    (r.value.is_finite() && (0.0..=max).contains(&r.value)).then_some(r.value)
}

/// The drive letters of the only disk of `model` in the inventory (two disks of one model cannot be told apart),
/// with the evidence of the key.
fn letters(inv: Inv<'_>, model: &str, evidence: &mut Vec<Evidence>) -> Option<String> {
    let of_model: Vec<String> = inv
        .indices("disk")
        .into_iter()
        .filter(|i| {
            inv.get(&format!("disk.{i}.model"))
                .is_some_and(|m| crate::mapper::same_disk_model(m, model))
        })
        .collect();
    let [i] = of_model.as_slice() else {
        return None;
    };
    let key = format!("disk.{i}.volumes");
    let v = inv.get(&key)?.trim();
    if v.is_empty() {
        return None;
    }
    evidence.push(Evidence::inventory(&key, v));
    Some(v.to_owned())
}

/// What D16 found on one drive.
#[derive(Default)]
struct Found {
    /// Sentences of the findings that call for the steps; `warning`: one of them is an error or a warning.
    advised: Vec<String>,
    warning: bool,
    /// Sentences of what is watched: counts above zero that did not rise in the window.
    watched: Vec<String>,
    /// Notes: a temperature warning, a count back to zero, an unknown warning bit.
    notes: Vec<String>,
    /// Facts for a drive with nothing to report ("wear 3 % of its rated endurance").
    facts: Vec<String>,
    /// Whether any reading of the drive could be used.
    read: bool,
    /// 432: the shortest span, in seconds, over which one of its error counts was read (capped at the rise window);
    /// `None` without an error count.
    counted_over: Option<u64>,
}

/// 432 (BC-3236): the seconds between the first and the last reading of a count, at most the rise window.
fn read_seconds(c: &CounterSpan) -> u64 {
    let cap = D16_RISE_DAYS.saturating_mul(86_400);
    let secs = c.last_at.micros_since(c.first_at).max(0) / 1_000_000;
    u64::try_from(secs.min(cap)).unwrap_or(0)
}

/// 432: the time a count was read over, as the texts name it: "the last 30 days" once the readings cover the rise
/// window, "the 12 min of readings" otherwise.
fn read_window(seconds: u64) -> String {
    if seconds >= u64::try_from(D16_RISE_DAYS.saturating_mul(86_400)).unwrap_or(u64::MAX) {
        format!("the last {D16_RISE_DAYS} days")
    } else {
        format!("the {} of readings", read_span_text(seconds))
    }
}

/// 432: "12 min", "20 h", "7 days": hours up to two days, whole days after.
fn read_span_text(seconds: u64) -> String {
    if seconds < 2 * 86_400 {
        words::duration(seconds)
    } else {
        words::count(
            usize::try_from(seconds / 86_400).unwrap_or(usize::MAX),
            "day",
            "days",
        )
    }
}

/// Item 558 (BC-3443): the metric of the [`NotRead`] entry of a read of the drives' health that failed whole (it names
/// no series of its own: the read gives none of [`SERIES`]).
pub const HEALTH_READ: &str = "disk.health";

/// The series D16 reads, counts and states.
const SERIES: [&str; 7] = [
    "disk.reallocated",
    "disk.pending",
    "disk.uncorrectable",
    "disk.media_errors",
    "disk.critical_warning",
    "disk.spare",
    "disk.wear",
];

/// D16 on one drive named `name`. Item 530 (BC-977): `unread` holds its series with readings that could not be read;
/// a count among them gives what its readings read show (a rise, a warning) but no "has not risen" or "unchanged".
/// Review 557-correctness-1: a count whose only readings not read are its oldest kept ones ([`NotRead::oldest`]) is
/// judged over its window; it is "unchanged since the oldest reading Perfy could read", never since the oldest it keeps.
fn judge(d: &DriveHealth, name: &str, evidence: &mut Vec<Evidence>, unread: &[&NotRead]) -> Found {
    let mut f = Found::default();
    for (count, span) in d.counts() {
        let Some(c) = span.filter(|c| usable_count(c.first) && usable_count(c.last)) else {
            continue;
        };
        let partial = unread
            .iter()
            .any(|n| !n.oldest && n.metric == count.series());
        let oldest_unread = unread
            .iter()
            .any(|n| n.oldest && n.metric == count.series());
        f.read = true;
        let over = read_seconds(c);
        f.counted_over = Some(f.counted_over.map_or(over, |o| o.min(over)));
        evidence.push(Evidence::telemetry(
            &format!("{} of {}", count.series(), d.model),
            format!(
                "{} on {}, {} on {}; {} in {}",
                c.first,
                Date::of(c.first_at),
                c.last,
                Date::of(c.last_at),
                words::count(
                    usize::try_from(c.rises).unwrap_or(usize::MAX),
                    "rise",
                    "rises"
                ),
                read_window(over)
            ),
        ));
        let last_rise = Date::of(c.last_rise_at.unwrap_or(c.last_at));
        if c.rises >= 1 && c.last > 0 {
            f.warning = true;
            f.advised.push(format!(
                "On {name}, {} rose {} in the last {D16_RISE_DAYS} days, to {}, the last time on {last_rise}: {}.",
                count.name(),
                times(c.rises),
                c.last,
                count.why()
            ));
        } else if c.rises >= 1 {
            f.notes.push(format!(
                "On {name}, {} rose in the last {D16_RISE_DAYS} days and is back to 0.",
                count.name()
            ));
        } else if partial {
            // Item 530: not judged (named by `d16`).
        } else if c.last > 0 {
            f.watched.push(if c.first == c.last && oldest_unread {
                format!(
                    "On {name}, {} is {}, unchanged since the oldest reading Perfy could read, on {} (the older \
                     readings Perfy keeps could not be read).",
                    count.name(),
                    c.last,
                    Date::of(c.first_at)
                )
            } else if c.first == c.last {
                format!(
                    "On {name}, {} is {}, unchanged since the oldest reading Perfy keeps, on {}.",
                    count.name(),
                    c.last,
                    Date::of(c.first_at)
                )
            } else {
                format!(
                    "On {name}, {} is {} and has not risen in {}.",
                    count.name(),
                    c.last,
                    read_window(over)
                )
            });
        }
    }
    if let Some(r) = &d.critical_warning {
        match warning_bits(r) {
            Some(bits) => {
                f.read = true;
                evidence.push(Evidence::telemetry(
                    &format!("disk.critical_warning of {}", d.model),
                    format!("0x{bits:02X} at {}", utc_minute_text(r.at)),
                ));
                let spare = d.spare.as_ref().and_then(|s| share(s, 1.0));
                let health: Vec<String> = HEALTH_BITS
                    .iter()
                    .filter(|(b, _)| bits & b != 0)
                    .map(|(b, text)| match spare.filter(|_| *b == SPARE_LOW) {
                        Some(s) => format!("{text} ({} spare left)", words::pct(s)),
                        None => (*text).to_owned(),
                    })
                    .collect();
                if !health.is_empty() {
                    f.warning = true;
                    f.advised.push(format!(
                        "{} reported at its latest reading, on {}, that {}: the drive raises this critical warning \
                         about its own health, as the NVMe specification defines it.",
                        capitalise(name),
                        utc_minute_text(r.at),
                        and_list(&health)
                    ));
                }
                if bits & TEMPERATURE != 0 {
                    f.notes.push(format!(
                        "{} also reported a temperature outside its limits at that reading: see NVMe thermal \
                         throttling for how hot it runs.",
                        capitalise(name)
                    ));
                }
                let known = HEALTH_BITS.iter().fold(TEMPERATURE, |m, (b, _)| m | b);
                if bits & !known != 0 {
                    f.notes.push(format!(
                        "{} also set a warning bit that Perfy does not know, so it is not judged.",
                        capitalise(name)
                    ));
                }
            }
            None => evidence.push(Evidence::telemetry(
                &format!("disk.critical_warning of {}", d.model),
                "not a reading (left out)",
            )),
        }
    }
    if let Some(r) = &d.spare
        && let Some(s) = share(r, 1.0)
    {
        f.read = true;
        evidence.push(Evidence::telemetry(
            &format!("disk.spare of {}", d.model),
            format!("{} at {}", words::pct(s), utc_minute_text(r.at)),
        ));
    }
    if let Some(r) = &d.wear {
        match share(r, 2.55) {
            Some(w) => {
                f.read = true;
                let used = format!("{:.0} %", (w * 100.0).round());
                evidence.push(Evidence::telemetry(
                    &format!("disk.wear of {}", d.model),
                    format!("{used} at {}", utc_minute_text(r.at)),
                ));
                if w >= 1.0 {
                    f.advised.push(format!(
                        "{} has used {used} of its rated endurance, as the drive estimates it: from 100 % its \
                         maker no longer expects it to last, though the NVMe specification says this need not mean a \
                         failure.",
                        capitalise(name)
                    ));
                } else {
                    f.facts.push(format!("{used} of its rated endurance used"));
                }
            }
            None => evidence.push(Evidence::telemetry(
                &format!("disk.wear of {}", d.model),
                "not a reading (left out)",
            )),
        }
    }
    f
}

/// D16 over the drive health readings of every drive.
pub fn d16(inv: Inv<'_>, telemetry: &Telemetry) -> Item {
    let mut item = Item::new(RuleId::D16, Check::DayZero, State::InsufficientEvidence, "");
    const MISSING: &str = "telemetry disk health (disk.reallocated, disk.pending, disk.uncorrectable, \
                           disk.media_errors, disk.critical_warning, disk.spare, disk.wear)";
    let mut drives: Vec<&DriveHealth> = telemetry.drive_health.iter().collect();
    // The same text whatever the order of the input.
    drives.sort_by(|a, b| {
        (a.model.as_str(), a.protocol)
            .cmp(&(b.model.as_str(), b.protocol))
            .then_with(|| format!("{a:?}").cmp(&format!("{b:?}")))
    });
    let (mut advised, mut watched, mut fine, mut steps) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut warning = false;
    let mut read = 0usize;
    // 432: the shortest time any error count of any drive was read over.
    let mut counted_over: Option<u64> = None;
    // Item 530 (BC-977): the drives with readings that could not be read, and those series: what their readings read
    // show is said, but they are never among the drives that report nothing.
    let mut not_judged: Vec<String> = Vec::new();
    let mut unread_series: Vec<&NotRead> = Vec::new();
    for d in drives {
        let mut evidence = Vec::new();
        let name = match letters(inv, &d.model, &mut evidence) {
            Some(v) => format!("the {} drive ({v})", d.model),
            None => format!("the {} drive", d.model),
        };
        let unread: Vec<&NotRead> = telemetry
            .not_read
            .iter()
            .filter(|n| n.entity == d.model && SERIES.contains(&n.metric.as_str()))
            .collect();
        let f = judge(d, &name, &mut evidence, &unread);
        item.evidence.extend(evidence);
        // Review 557-correctness-1: oldest kept readings not read leave the drive judged, and are named.
        if unread.iter().any(|n| !n.oldest) && !not_judged.contains(&name) {
            not_judged.push(name.clone());
        }
        for n in unread {
            if !unread_series.contains(&n) {
                unread_series.push(n);
            }
        }
        if !f.read {
            continue;
        }
        read = read.saturating_add(1);
        if !not_judged.contains(&name) {
            counted_over = match (counted_over, f.counted_over) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        item.notes.extend(f.notes);
        if !f.advised.is_empty() {
            warning |= f.warning;
            advised.extend(f.advised);
            steps.push(format!(
                "Back up the files you need from {name} to another drive now, before anything else."
            ));
            steps.push(format!(
                "Then run the diagnostic tool of the drive's maker (from the maker's support site) on {name}, and \
                 follow what it finds: the maker decides whether the drive needs replacing."
            ));
        }
        watched.extend(f.watched);
        if not_judged.contains(&name) {
            // Item 530: named below, never as a drive that reports nothing.
        } else if f.facts.is_empty() {
            fine.push(name);
        } else {
            fine.push(format!("{name} ({})", f.facts.join(", ")));
        }
    }
    // Item 530: what could not be read is a missing input, whatever the verdict.
    item.missing
        .extend(unread_series.iter().map(|n| n.missing()));
    let unjudged = (!not_judged.is_empty()).then(|| {
        format!(
            "The health readings of {} could not all be read, so {} not judged.",
            and_list(&not_judged),
            if not_judged.len() == 1 {
                "it is"
            } else {
                "they are"
            }
        )
    });
    if read == 0 && unjudged.is_none() {
        // Item 558 (BC-3443): a read of the drives' health that failed whole is no health reading that was not stored.
        if let Some(n) = telemetry.not_read_of(&[HEALTH_READ], None) {
            item.missing.push(n.missing());
            item.summary = "The drive health readings of the last 30 days could not be read, so the drives are not \
                            judged."
                .to_owned();
            return item;
        }
        item.missing.push(MISSING.to_owned());
        item.summary = "No drive health readings of the last 30 days are stored.".to_owned();
        return item;
    }
    if let Some(sentence) = unjudged {
        if advised.is_empty() && watched.is_empty() {
            // Item 530: no verdict that no drive reports anything while one is not judged.
            item.summary = if fine.is_empty() {
                sentence
            } else {
                format!(
                    "No drive reports a warning at its latest reading: {}. {sentence}",
                    and_list(&fine)
                )
            };
            return item;
        }
        item.notes.push(sentence);
    }
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some(READ.to_owned());
    if !advised.is_empty() {
        item.state = State::Advised;
        item.severity = if warning {
            Severity::Warning
        } else {
            Severity::Info
        };
        item.summary = advised.join(" ");
        item.actions = steps;
        item.notes.extend(watched);
    } else if !watched.is_empty() {
        item.state = State::Watching { until: None };
        let mut s = watched.join(" ");
        s.push_str(&format!(
            " These errors are not new: Perfy advises a backup and the maker's check if such a count rises within \
             {D16_RISE_DAYS} days."
        ));
        item.summary = s;
    } else {
        match counted_over {
            // 432 (BC-3236): no error count is read, so no rise is claimed: what holds is the warning state.
            None => {
                item.state = State::Ok;
                item.summary = format!(
                    "No drive reports a warning at its latest reading: {}.",
                    and_list(&fine)
                );
            }
            Some(over) if over >= D16_OBSERVED_MIN_SECONDS => {
                item.state = State::Ok;
                item.summary = format!(
                    "No error count rose in {} and no drive reports a warning: {}.",
                    read_window(over),
                    and_list(&fine)
                );
            }
            // 432: what holds at once is kept, and the rest waits for more readings.
            Some(over) => {
                item.confidence = None;
                item.why = None;
                item.missing.push(words::waiting_for_data(
                    &format!("{} of error count readings", read_span_text(over)),
                    &words::duration(D16_OBSERVED_MIN_SECONDS),
                ));
                item.summary = format!(
                    "No drive reports a warning at its latest reading: {}. Its error counts were read over {} only, \
                     too little to tell whether one rises.",
                    and_list(&fine),
                    read_span_text(over)
                );
            }
        }
    }
    item
}

/// "1 time", "3 times".
fn times(n: u32) -> String {
    format!("{n} {}", if n == 1 { "time" } else { "times" })
}

/// "A", "A and B", "A, B and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
#[path = "health_tests.rs"]
mod tests;
