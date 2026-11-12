//! Windows time zones for display (PG-04; docs/design/ui.md, M5 notes; conventions.md section 7.2): the zone
//! Windows uses now ([`current`]), every zone Windows knows ([`zones`], [`by_key`]), the transition rules of a zone
//! for one year ([`rules_for_year`], `GetTimeZoneInformationForYear`, which applies the zone's dynamic
//! daylight-saving rules) with a pure evaluation of them ([`YearRules::offset_min_at`]), and Windows' own conversion
//! of a UTC instant to a zone's local time ([`to_local_us`], [`offset_min`], `SystemTimeToTzSpecificLocalTimeEx`),
//! the reference the evaluation is checked against in every zone. With "Adjust for daylight saving time
//! automatically" off, both take the zone's own fields instead, as Windows' clock does
//! ([`Zone::daylight_adjustment_disabled`]). Stored time stays UTC; local time is for display only. The window is
//! the consumer (user session); no service calls these.
//!
//! `DYNAMIC_TIME_ZONE_INFORMATION` ends with a BOOLEAN that windows-sys declares as Rust `bool`, so Windows never
//! fills a windows-sys value of it here: [`Zone`] holds a `#[repr(C)]` mirror whose last field is a byte, with its
//! size, alignment and offsets asserted against the windows-sys type, and the calls take a pointer to the mirror.
//! Rules and times Windows returns are checked against the documented ranges (`Error::Malformed` otherwise).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_until_nul;
use crate::error::{Error, Result};
use std::fmt;
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, FileTimeToSystemTime,
    GetDynamicTimeZoneInformation, GetTimeZoneInformationForYear, SystemTimeToFileTime,
    SystemTimeToTzSpecificLocalTime, SystemTimeToTzSpecificLocalTimeEx, TIME_ZONE_ID_INVALID,
    TIME_ZONE_INFORMATION,
};

/// `DYNAMIC_TIME_ZONE_INFORMATION` (timezoneapi.h lines 45-55, Windows SDK 10.0.26100.0) with its final BOOLEAN as a
/// byte.
#[repr(C)]
#[derive(Clone, Copy)]
struct DynamicTzi {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SYSTEMTIME,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SYSTEMTIME,
    daylight_bias: i32,
    key_name: [u16; 128],
    dynamic_daylight_time_disabled: u8,
}

const _: () = assert!(size_of::<DynamicTzi>() == size_of::<DYNAMIC_TIME_ZONE_INFORMATION>());
const _: () = assert!(align_of::<DynamicTzi>() == align_of::<DYNAMIC_TIME_ZONE_INFORMATION>());
const _: () = assert!(
    core::mem::offset_of!(DynamicTzi, standard_date)
        == core::mem::offset_of!(DYNAMIC_TIME_ZONE_INFORMATION, StandardDate)
);
const _: () = assert!(
    core::mem::offset_of!(DynamicTzi, standard_bias)
        == core::mem::offset_of!(DYNAMIC_TIME_ZONE_INFORMATION, StandardBias)
);
const _: () = assert!(
    core::mem::offset_of!(DynamicTzi, daylight_date)
        == core::mem::offset_of!(DYNAMIC_TIME_ZONE_INFORMATION, DaylightDate)
);
const _: () = assert!(
    core::mem::offset_of!(DynamicTzi, daylight_bias)
        == core::mem::offset_of!(DYNAMIC_TIME_ZONE_INFORMATION, DaylightBias)
);
const _: () = assert!(
    core::mem::offset_of!(DynamicTzi, key_name)
        == core::mem::offset_of!(DYNAMIC_TIME_ZONE_INFORMATION, TimeZoneKeyName)
);
const _: () = assert!(
    core::mem::offset_of!(DynamicTzi, dynamic_daylight_time_disabled)
        == core::mem::offset_of!(DYNAMIC_TIME_ZONE_INFORMATION, DynamicDaylightTimeDisabled)
);

impl DynamicTzi {
    fn zeroed() -> Self {
        DynamicTzi {
            bias: 0,
            standard_name: [0; 32],
            standard_date: SYSTEMTIME::default(),
            standard_bias: 0,
            daylight_name: [0; 32],
            daylight_date: SYSTEMTIME::default(),
            daylight_bias: 0,
            key_name: [0; 128],
            dynamic_daylight_time_disabled: 0,
        }
    }

    fn as_win(&self) -> *const DYNAMIC_TIME_ZONE_INFORMATION {
        std::ptr::from_ref(self).cast()
    }

    fn as_win_mut(&mut self) -> *mut DYNAMIC_TIME_ZONE_INFORMATION {
        std::ptr::from_mut(self).cast()
    }

    /// The zone's own fields as a `TIME_ZONE_INFORMATION`: its biases and its transition dates as Windows returned
    /// them in this structure.
    fn own_fields(&self) -> TIME_ZONE_INFORMATION {
        TIME_ZONE_INFORMATION {
            Bias: self.bias,
            StandardName: self.standard_name,
            StandardDate: self.standard_date,
            StandardBias: self.standard_bias,
            DaylightName: self.daylight_name,
            DaylightDate: self.daylight_date,
            DaylightBias: self.daylight_bias,
        }
    }
}

/// One Windows time zone, as Windows describes it (`DYNAMIC_TIME_ZONE_INFORMATION`).
#[derive(Clone, Copy)]
pub struct Zone {
    tzi: DynamicTzi,
}

impl Zone {
    /// The zone's registry key name (`Pacific Standard Time`, `W. Europe Standard Time`): its stable identifier, the
    /// same on every Windows display language.
    pub fn key(&self) -> String {
        wide_until_nul(&self.tzi.key_name)
    }

    /// "Adjust for daylight saving time automatically" is off (`DynamicDaylightTimeDisabled`, set in the zone of
    /// [`current`]; the zones of [`zones`] have it clear, measured 2026-11-01). Windows' clock then follows the
    /// zone's own fields ([`Zone::own_rules`]), and the setting zeroes their dates, which keeps the zone on its base
    /// bias all year (*inferred*: Microsoft Learn documents a zero `wMonth` as the way to disable daylight time, and
    /// `TIME_ZONE_ID_UNKNOWN` when "automatic adjustment for daylight saving time is disabled", from knowledge).
    /// [`rules_for_year`] and [`to_local_us`] apply it, so callers need not. Windows' own calls would not: with the
    /// flag set, `GetTimeZoneInformationForYear` and `SystemTimeToTzSpecificLocalTimeEx` take the zone's fixed
    /// registry rules, which keep daylight time, and ignore the structure's dates (N4-WIN-01; measured
    /// 2026-11-01).
    pub fn daylight_adjustment_disabled(&self) -> bool {
        self.tzi.dynamic_daylight_time_disabled != 0
    }

    /// The rules in the zone's own fields, the same every year: for a zone of [`zones`] its fixed rules from the
    /// registry; for [`current`] with "Adjust for daylight saving time automatically" off, the rules Windows' clock
    /// applies. [`rules_for_year`] returns these when [`Zone::daylight_adjustment_disabled`].
    pub fn own_rules(&self) -> Result<YearRules> {
        rules_of(&self.tzi.own_fields()).map_err(|_| BAD_OWN_RULE)
    }
}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Zone")
            .field("key", &self.key())
            .field("bias", &self.tzi.bias)
            .field(
                "daylight_adjustment_disabled",
                &self.daylight_adjustment_disabled(),
            )
            .finish()
    }
}

/// The zone Windows uses now (`GetDynamicTimeZoneInformation`; no privilege needed).
pub fn current() -> Result<Zone> {
    let mut tzi = DynamicTzi::zeroed();
    // SAFETY: the pointer is to a writable mirror of DYNAMIC_TIME_ZONE_INFORMATION (same size, alignment and field
    // offsets, asserted above; its last field is a byte, so any value Windows writes is valid) that outlives the
    // call.
    let id = unsafe { GetDynamicTimeZoneInformation(tzi.as_win_mut()) };
    if id == TIME_ZONE_ID_INVALID {
        return Err(Error::last("GetDynamicTimeZoneInformation"));
    }
    Ok(Zone { tzi })
}

/// Most zones read from one enumeration (Windows 11 lists about 140).
const MAX_ZONES: u32 = 1024;

/// Every zone Windows knows, in its enumeration order (`EnumDynamicTimeZoneInformation`). An entry that fails to
/// read is skipped; the call fails only when no entry could be read.
pub fn zones() -> Result<Vec<Zone>> {
    let mut out = Vec::new();
    let mut first_error = None;
    for index in 0..MAX_ZONES {
        let mut tzi = DynamicTzi::zeroed();
        // SAFETY: as in `current`: a writable mirror of DYNAMIC_TIME_ZONE_INFORMATION that outlives the call.
        let rc = unsafe { EnumDynamicTimeZoneInformation(index, tzi.as_win_mut()) };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != 0 {
            first_error.get_or_insert(Error::win32("EnumDynamicTimeZoneInformation", rc));
            continue;
        }
        out.push(Zone { tzi });
    }
    match first_error {
        Some(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// The zone with registry key `key` (ASCII case ignored, as the registry does); `None` when Windows knows no such
/// zone.
pub fn by_key(key: &str) -> Result<Option<Zone>> {
    Ok(zones()?
        .into_iter()
        .find(|z| z.key().eq_ignore_ascii_case(key)))
}

/// A transition of a zone's rules for one year (a `SYSTEMTIME` in `TIME_ZONE_INFORMATION`): the local time at which
/// standard or daylight time starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    /// 0 for a rule that recurs every year: the `day`-th `weekday` of `month` (`day` 5 = the last one). Otherwise
    /// an absolute date: `day` is the day of the month of that year (documented "absolute format").
    pub year: u16,
    /// 1 to 12.
    pub month: u8,
    /// 0 = Sunday to 6 = Saturday (recurring rules; not checked for an absolute date).
    pub weekday: u8,
    /// 1 to 5 for a recurring rule, 1 to 31 for an absolute date.
    pub day: u8,
    /// Local time of the transition (Windows writes 24:00 as 23:59:59.999).
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millis: u16,
}

/// Malformed rule data from Windows.
const BAD_RULE: Error = Error::Malformed {
    api: "GetTimeZoneInformationForYear",
    what: "a transition or bias outside the documented ranges",
};

/// Malformed rule data in a zone's own fields ([`Zone::own_rules`]).
const BAD_OWN_RULE: Error = Error::Malformed {
    api: "Get/EnumDynamicTimeZoneInformation",
    what: "a transition or bias outside the documented ranges",
};

/// The transition of `st`; `None` for `wMonth` 0 (the year has no daylight time).
fn transition(st: &SYSTEMTIME) -> Result<Option<Transition>> {
    if st.wMonth == 0 {
        return Ok(None);
    }
    let byte = |v: u16, max: u16| -> Result<u8> {
        if v <= max {
            u8::try_from(v).map_err(|_| BAD_RULE)
        } else {
            Err(BAD_RULE)
        }
    };
    let month = byte(st.wMonth, 12)?;
    let absolute = st.wYear != 0;
    let (weekday, day) = if absolute {
        (
            byte(st.wDayOfWeek, u16::MAX).unwrap_or(0),
            byte(st.wDay, 31)?,
        )
    } else {
        (byte(st.wDayOfWeek, 6)?, byte(st.wDay, 5)?)
    };
    if day == 0 || st.wMilliseconds > 999 {
        return Err(BAD_RULE);
    }
    Ok(Some(Transition {
        year: st.wYear,
        month,
        weekday,
        day,
        hour: byte(st.wHour, 23)?,
        minute: byte(st.wMinute, 59)?,
        second: byte(st.wSecond, 59)?,
        millis: st.wMilliseconds,
    }))
}

/// Largest bias accepted, in minutes (Windows' zones span UTC-12:00 to UTC+14:00; daylight biases are an hour or
/// less).
const MAX_BIAS_MIN: i32 = 24 * 60;

/// A zone's rules for one year (`TIME_ZONE_INFORMATION` from `GetTimeZoneInformationForYear`), Windows' convention:
/// UTC = local time + bias, in minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YearRules {
    /// The base bias (`Bias`; 480 for Pacific time, -60 for Berlin).
    pub bias_min: i32,
    /// Added to the base bias during standard time (`StandardBias`, usually 0; ignored without daylight time).
    pub standard_bias_min: i32,
    /// Added to the base bias during daylight time (`DaylightBias`, usually -60).
    pub daylight_bias_min: i32,
    /// When standard time starts, in local daylight time; `None` when the year has no daylight time.
    pub standard: Option<Transition>,
    /// When daylight time starts, in local standard time; `None` when the year has no daylight time.
    pub daylight: Option<Transition>,
}

impl YearRules {
    /// Whether the year has daylight time (both transitions given).
    pub fn has_daylight(&self) -> bool {
        self.standard.is_some() && self.daylight.is_some()
    }
}

fn rules_of(tzi: &TIME_ZONE_INFORMATION) -> Result<YearRules> {
    let bias = |v: i32| {
        if v.checked_abs().is_some_and(|a| a <= MAX_BIAS_MIN) {
            Ok(v)
        } else {
            Err(BAD_RULE)
        }
    };
    let standard = transition(&tzi.StandardDate)?;
    let daylight = transition(&tzi.DaylightDate)?;
    // Windows gives both dates or neither; one without the other is not a rule.
    if standard.is_some() != daylight.is_some() {
        return Err(BAD_RULE);
    }
    Ok(YearRules {
        bias_min: bias(tzi.Bias)?,
        standard_bias_min: bias(tzi.StandardBias)?,
        daylight_bias_min: bias(tzi.DaylightBias)?,
        standard,
        daylight,
    })
}

/// The rules of `zone` for `year`: the zone's dynamic daylight-saving rules for that year
/// (`GetTimeZoneInformationForYear`), so a year before or after a change of a country's rules gets its own. With
/// "Adjust for daylight saving time automatically" off ([`Zone::daylight_adjustment_disabled`]), the zone's own
/// fields ([`Zone::own_rules`]), the same every year, as Windows' clock applies them.
pub fn rules_for_year(zone: &Zone, year: u16) -> Result<YearRules> {
    if zone.daylight_adjustment_disabled() {
        return zone.own_rules();
    }
    let mut tzi = TIME_ZONE_INFORMATION::default();
    // SAFETY: `zone.tzi` is a valid mirror of DYNAMIC_TIME_ZONE_INFORMATION, read only; `tzi` is a writable
    // TIME_ZONE_INFORMATION (integers and UTF-16 arrays only, any bytes valid); both outlive the call.
    let ok = unsafe { GetTimeZoneInformationForYear(year, zone.tzi.as_win(), &mut tzi) };
    if ok == 0 {
        return Err(Error::last("GetTimeZoneInformationForYear"));
    }
    rules_of(&tzi)
}

/// µs per minute and per day.
const US_PER_MIN: i64 = 60_000_000;
const US_PER_DAY: i64 = 86_400_000_000;

/// Days from 1970-01-01 of the proleptic Gregorian date `y-m-d` (H. Hinnant's `days_from_civil`); `None` on an
/// overflow.
fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    let y = if m <= 2 { y.checked_sub(1)? } else { y };
    let era = y.checked_div_euclid(400)?;
    let yoe = y.checked_rem_euclid(400)?;
    let mp = m.checked_add(9)?.checked_rem_euclid(12)?;
    let doy = mp
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(d)?
        .checked_sub(1)?;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe.checked_div(4)?)?
        .checked_sub(yoe.checked_div(100)?)?
        .checked_add(doy)?;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

impl Transition {
    /// The local wall time of this transition in `year`, as µs since 1970-01-01 of that wall time: an absolute date
    /// in its own year, or the `day`-th `weekday` of `month` of `year` for a recurring rule (5 = the last one, the
    /// documented meaning when that weekday occurs only four times). `None` on an overflow.
    pub fn local_us(&self, year: i32) -> Option<i64> {
        let month = i64::from(self.month);
        let date = if self.year != 0 {
            days_from_civil(i64::from(self.year), month, i64::from(self.day))?
        } else {
            let y = i64::from(year);
            let first = days_from_civil(y, month, 1)?;
            let next = if month == 12 {
                days_from_civil(y.checked_add(1)?, 1, 1)?
            } else {
                days_from_civil(y, month.checked_add(1)?, 1)?
            };
            // 1970-01-01 was a Thursday (4).
            let first_weekday = first.checked_add(4)?.checked_rem_euclid(7)?;
            let to_weekday = i64::from(self.weekday)
                .checked_sub(first_weekday)?
                .checked_rem_euclid(7)?;
            let mut day = first
                .checked_add(to_weekday)?
                .checked_add(i64::from(self.day).checked_sub(1)?.checked_mul(7)?)?;
            while day >= next {
                day = day.checked_sub(7)?;
            }
            day
        };
        let ms = i64::from(self.hour)
            .checked_mul(60)?
            .checked_add(i64::from(self.minute))?
            .checked_mul(60)?
            .checked_add(i64::from(self.second))?
            .checked_mul(1_000)?
            .checked_add(i64::from(self.millis))?;
        date.checked_mul(US_PER_DAY)?
            .checked_add(ms.checked_mul(1_000)?)
    }
}

impl YearRules {
    /// The UTC offset in minutes east of UTC (local time minus UTC) that these rules, read for `year`, give at the
    /// UTC instant `utc_us` of that year: Windows' semantics of `TIME_ZONE_INFORMATION` (daylight time starts at
    /// its date in local standard time and ends at the standard date in local daylight time; a start after the end
    /// is the southern hemisphere's order; without daylight time the base bias alone applies). Pure, for the
    /// window's cached rules. `None` on an overflow.
    ///
    /// Exact against Windows' own conversion ([`offset_min`]) for an instant outside the first and last 7 days of its
    /// UTC year, in every zone Windows lists, 1970 to 2060 (144 zones, 2026-11-01;
    /// `os_the_rules_of_each_year_give_windows_offsets_in_every_zone`). Inside those 14 days, Windows may switch
    /// between two years' rules at another instant than this evaluation does, wherever a zone's rules change from
    /// one year to the next or the year lies before the zone's first dynamic entry: measured on 2026-11-01 in 55
    /// zone-years of 1970 to 2060 (2 690 instants of an hourly sweep), for example Argentina 2007, Samoa 2012,
    /// Volgograd 2019, Alberta 2026 and Central Brazilian in most years from 1971 to 2003. So ask [`offset_min`] in
    /// those 14 days, in every zone and year: the examples are not a list to check against.
    pub fn offset_min_at(&self, year: i32, utc_us: i64) -> Option<i32> {
        let (Some(standard), Some(daylight)) = (self.standard, self.daylight) else {
            return self.bias_min.checked_neg();
        };
        let std_bias = self.bias_min.checked_add(self.standard_bias_min)?;
        let dst_bias = self.bias_min.checked_add(self.daylight_bias_min)?;
        let utc_of =
            |local: i64, bias: i32| local.checked_add(i64::from(bias).checked_mul(US_PER_MIN)?);
        let dst_start = utc_of(daylight.local_us(year)?, std_bias)?;
        let std_start = utc_of(standard.local_us(year)?, dst_bias)?;
        let dst = if dst_start < std_start {
            dst_start <= utc_us && utc_us < std_start
        } else {
            !(std_start <= utc_us && utc_us < dst_start)
        };
        (if dst { dst_bias } else { std_bias }).checked_neg()
    }
}

/// 100 ns intervals from 1601-01-01 (the `FILETIME` epoch) to 1970-01-01.
const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

/// The `FILETIME` of `us` µs since 1970-01-01; `None` before 1601 or past the range of 100 ns in an `i64`.
fn filetime_of_us(us: i64) -> Option<FILETIME> {
    let ticks = u64::try_from(us.checked_mul(10)?.checked_add(FILETIME_UNIX_EPOCH)?).ok()?;
    let [b0, b1, b2, b3, b4, b5, b6, b7] = ticks.to_le_bytes();
    Some(FILETIME {
        dwLowDateTime: u32::from_le_bytes([b0, b1, b2, b3]),
        dwHighDateTime: u32::from_le_bytes([b4, b5, b6, b7]),
    })
}

/// µs since 1970-01-01 of a `FILETIME`; `None` past the range of an `i64`.
fn us_of_filetime(ft: &FILETIME) -> Option<i64> {
    let [l0, l1, l2, l3] = ft.dwLowDateTime.to_le_bytes();
    let [h0, h1, h2, h3] = ft.dwHighDateTime.to_le_bytes();
    let ticks = i64::try_from(u64::from_le_bytes([l0, l1, l2, l3, h0, h1, h2, h3])).ok()?;
    ticks.checked_sub(FILETIME_UNIX_EPOCH)?.checked_div(10)
}

const OUT_OF_RANGE: Error = Error::Unsupported {
    api: "FileTimeToSystemTime",
    what: "an instant outside the SYSTEMTIME range (years 1601 to 30827)",
};

fn system_time_of_us(us: i64) -> Result<SYSTEMTIME> {
    let ft = filetime_of_us(us).ok_or(OUT_OF_RANGE)?;
    let mut st = SYSTEMTIME::default();
    // SAFETY: `ft` is a valid FILETIME and `st` a writable SYSTEMTIME (integer fields only), both outliving the call.
    let ok = unsafe { FileTimeToSystemTime(&ft, &mut st) };
    if ok == 0 {
        return Err(OUT_OF_RANGE);
    }
    Ok(st)
}

fn us_of_system_time(st: &SYSTEMTIME) -> Result<i64> {
    let mut ft = FILETIME::default();
    // SAFETY: `st` is a valid SYSTEMTIME and `ft` a writable FILETIME (integer fields only), both outliving the call.
    let ok = unsafe { SystemTimeToFileTime(st, &mut ft) };
    if ok == 0 {
        return Err(Error::last("SystemTimeToFileTime"));
    }
    us_of_filetime(&ft).ok_or(OUT_OF_RANGE)
}

/// Windows' local time of `utc` with the zone's registry rules (`SystemTimeToTzSpecificLocalTimeEx`): the dynamic
/// rules of its year, or with `DynamicDaylightTimeDisabled` set the fixed ones; the dates in `tzi` are not read.
fn local_by_registry_rules(tzi: &DynamicTzi, utc: &SYSTEMTIME) -> Result<SYSTEMTIME> {
    let mut local = SYSTEMTIME::default();
    // SAFETY: `tzi` is a valid mirror of DYNAMIC_TIME_ZONE_INFORMATION (read only); `utc` is a valid SYSTEMTIME and
    // `local` a writable one; all outlive the call.
    let ok = unsafe { SystemTimeToTzSpecificLocalTimeEx(tzi.as_win(), utc, &mut local) };
    if ok == 0 {
        return Err(Error::last("SystemTimeToTzSpecificLocalTimeEx"));
    }
    Ok(local)
}

/// Windows' local time of `utc` with the zone's own fields only (`SystemTimeToTzSpecificLocalTime`, no registry
/// lookup): zeroed dates give the base bias all year.
fn local_by_own_fields(tzi: &DynamicTzi, utc: &SYSTEMTIME) -> Result<SYSTEMTIME> {
    let own = tzi.own_fields();
    let mut local = SYSTEMTIME::default();
    // SAFETY: `own` is a valid TIME_ZONE_INFORMATION (integers and UTF-16 arrays only, read only); `utc` is a valid
    // SYSTEMTIME and `local` a writable one; all outlive the call.
    let ok = unsafe { SystemTimeToTzSpecificLocalTime(&own, utc, &mut local) };
    if ok == 0 {
        return Err(Error::last("SystemTimeToTzSpecificLocalTime"));
    }
    Ok(local)
}

/// Windows' local time in `zone` of the UTC instant `utc_us` (µs since 1970-01-01 UTC), as µs since 1970-01-01 of
/// that local wall time: `SystemTimeToTzSpecificLocalTimeEx`, or with "Adjust for daylight saving time
/// automatically" off `SystemTimeToTzSpecificLocalTime` on the zone's own fields, the rules of [`rules_for_year`]
/// (BC-2661). Both work in whole milliseconds; the sub-millisecond part is carried over. Fails outside the years
/// 1601 to 30827.
pub fn to_local_us(zone: &Zone, utc_us: i64) -> Result<i64> {
    let sub_ms = utc_us.checked_rem_euclid(1_000).ok_or(OUT_OF_RANGE)?;
    let whole = utc_us.checked_sub(sub_ms).ok_or(OUT_OF_RANGE)?;
    let utc = system_time_of_us(whole)?;
    let local = if zone.daylight_adjustment_disabled() {
        local_by_own_fields(&zone.tzi, &utc)?
    } else {
        local_by_registry_rules(&zone.tzi, &utc)?
    };
    us_of_system_time(&local)?
        .checked_add(sub_ms)
        .ok_or(OUT_OF_RANGE)
}

/// The UTC offset of `zone` at the UTC instant `utc_us`, in minutes east of UTC (local time minus UTC: +60 for
/// Berlin in winter, -420 for Pacific daylight time), from [`to_local_us`]. Windows keeps the zone's rules cached:
/// measured 0.3 us a call in a release build (2026-11-01), against 15 to 30 us for one
/// [`rules_for_year`] (a registry read), so a caller can ask it for each instant it shows.
pub fn offset_min(zone: &Zone, utc_us: i64) -> Result<i32> {
    let delta = to_local_us(zone, utc_us)?
        .checked_sub(utc_us)
        .ok_or(OUT_OF_RANGE)?;
    i32::try_from(delta.checked_div(60_000_000).ok_or(OUT_OF_RANGE)?).map_err(|_| OUT_OF_RANGE)
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;
    use perfy_testkit::rng::Rng;

    const US_PER_MIN: i64 = 60_000_000;

    fn st(year: u16, month: u16, dow: u16, day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDayOfWeek: dow,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            wSecond: 0,
            wMilliseconds: 0,
        }
    }

    /// µs since 1970-01-01 of a UTC civil time (days from civil, H. Hinnant's algorithm).
    fn utc(y: i64, m: i64, d: i64, hour: i64, minute: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        ((days * 24 + hour) * 60 + minute) * US_PER_MIN
    }

    #[test]
    fn transitions_read_the_documented_formats_and_refuse_the_rest() {
        assert_eq!(
            transition(&st(0, 0, 0, 0, 0, 0)).unwrap(),
            None,
            "no daylight time"
        );
        let us = transition(&st(0, 3, 0, 2, 2, 0)).unwrap().unwrap();
        assert_eq!(
            (us.year, us.month, us.weekday, us.day, us.hour),
            (0, 3, 0, 2, 2)
        );
        let absolute = transition(&st(2025, 10, 9, 31, 23, 59)).unwrap().unwrap();
        assert_eq!(
            (absolute.year, absolute.day),
            (2025, 31),
            "weekday not checked"
        );
        let mut late = st(0, 12, 6, 5, 23, 59);
        late.wSecond = 59;
        late.wMilliseconds = 999;
        assert_eq!(
            transition(&late).unwrap().unwrap().millis,
            999,
            "24:00 as 23:59:59.999"
        );
        let bad = [
            st(0, 13, 0, 1, 2, 0),
            st(0, 3, 7, 1, 2, 0),
            st(0, 3, 0, 6, 2, 0),
            st(0, 3, 0, 0, 2, 0),
            st(2025, 3, 0, 32, 2, 0),
            st(0, 3, 0, 1, 24, 0),
            st(0, 3, 0, 1, 2, 60),
        ];
        for (case, b) in bad.iter().enumerate() {
            assert!(transition(b).is_err(), "case {case}");
        }
        let mut ms = st(0, 3, 0, 1, 2, 0);
        ms.wMilliseconds = 1000;
        assert!(transition(&ms).is_err());
    }

    #[test]
    fn rules_need_both_transitions_and_biases_within_a_day() {
        let mut tzi = TIME_ZONE_INFORMATION {
            Bias: 480,
            DaylightBias: -60,
            StandardDate: st(0, 11, 0, 1, 2, 0),
            DaylightDate: st(0, 3, 0, 2, 2, 0),
            ..Default::default()
        };
        let r = rules_of(&tzi).unwrap();
        assert!(r.has_daylight());
        assert_eq!(
            (r.bias_min, r.standard_bias_min, r.daylight_bias_min),
            (480, 0, -60)
        );
        tzi.DaylightDate = st(0, 0, 0, 0, 0, 0);
        assert!(
            rules_of(&tzi).is_err(),
            "a standard date without a daylight date"
        );
        tzi.StandardDate = st(0, 0, 0, 0, 0, 0);
        assert!(!rules_of(&tzi).unwrap().has_daylight());
        for bias in [1441, -1441, i32::MIN, i32::MAX] {
            tzi.Bias = bias;
            assert!(rules_of(&tzi).is_err(), "{bias}");
        }
    }

    #[test]
    fn filetimes_round_trip_and_refuse_instants_outside_their_range() {
        for us in [0, 1, -1, 1_700_000_000_000_000, -FILETIME_UNIX_EPOCH / 10] {
            let ft = filetime_of_us(us).unwrap();
            assert_eq!(us_of_filetime(&ft), Some(us), "{us}");
        }
        assert!(
            filetime_of_us(-FILETIME_UNIX_EPOCH / 10 - 1).is_none(),
            "before 1601"
        );
        assert!(filetime_of_us(i64::MAX).is_none());
        assert!(filetime_of_us(i64::MIN).is_none());
        let max = FILETIME {
            dwLowDateTime: u32::MAX,
            dwHighDateTime: u32::MAX,
        };
        assert_eq!(us_of_filetime(&max), None, "past i64");
    }

    fn rule(month: u8, weekday: u8, day: u8, hour: u8) -> Transition {
        Transition {
            year: 0,
            month,
            weekday,
            day,
            hour,
            minute: 0,
            second: 0,
            millis: 0,
        }
    }

    #[test]
    fn a_recurring_rule_names_the_nth_or_the_last_weekday_of_its_month() {
        // 2025: the 2nd Sunday of March is the 9th, the 1st Sunday of November the 2nd.
        assert_eq!(rule(3, 0, 2, 2).local_us(2025), Some(utc(2025, 3, 9, 2, 0)));
        assert_eq!(
            rule(11, 0, 1, 2).local_us(2025),
            Some(utc(2025, 11, 2, 2, 0))
        );
        // Day 5 is the last one: 30 March and 26 October 2025; February 2026 has four Sundays, the last the 22nd.
        assert_eq!(
            rule(3, 0, 5, 2).local_us(2025),
            Some(utc(2025, 3, 30, 2, 0))
        );
        assert_eq!(
            rule(10, 0, 5, 3).local_us(2025),
            Some(utc(2025, 10, 26, 3, 0))
        );
        assert_eq!(
            rule(2, 0, 5, 0).local_us(2026),
            Some(utc(2026, 2, 22, 0, 0))
        );
        // An absolute date keeps its own year; 23:59:59.999 is the last millisecond of its day.
        let absolute = Transition {
            year: 2024,
            month: 4,
            weekday: 0,
            day: 7,
            hour: 23,
            minute: 59,
            second: 59,
            millis: 999,
        };
        assert_eq!(absolute.local_us(2030), Some(utc(2024, 4, 8, 0, 0) - 1_000));
    }

    #[test]
    fn rules_give_the_northern_and_southern_offsets_of_their_year() {
        let pacific = YearRules {
            bias_min: 480,
            standard_bias_min: 0,
            daylight_bias_min: -60,
            standard: Some(rule(11, 0, 1, 2)),
            daylight: Some(rule(3, 0, 2, 2)),
        };
        let at = |r: &YearRules, t| r.offset_min_at(2025, t).unwrap();
        assert_eq!(at(&pacific, utc(2025, 3, 9, 10, 0) - 1), -480);
        assert_eq!(at(&pacific, utc(2025, 3, 9, 10, 0)), -420);
        assert_eq!(at(&pacific, utc(2025, 11, 2, 9, 0) - 1), -420);
        assert_eq!(at(&pacific, utc(2025, 11, 2, 9, 0)), -480);
        // Southern hemisphere: daylight time starts after it ends within the year.
        let sydney = YearRules {
            bias_min: -600,
            standard_bias_min: 0,
            daylight_bias_min: -60,
            standard: Some(rule(4, 0, 1, 3)),
            daylight: Some(rule(10, 0, 1, 2)),
        };
        assert_eq!(
            at(&sydney, utc(2025, 1, 15, 0, 0)),
            660,
            "summer in January"
        );
        assert_eq!(at(&sydney, utc(2025, 4, 5, 16, 0) - 1), 660);
        assert_eq!(at(&sydney, utc(2025, 4, 5, 16, 0)), 600);
        assert_eq!(at(&sydney, utc(2025, 10, 4, 16, 0) - 1), 600);
        assert_eq!(at(&sydney, utc(2025, 10, 4, 16, 0)), 660);
        // Without daylight time the base bias alone applies (StandardBias is then ignored, as documented).
        let india = YearRules {
            bias_min: -330,
            standard_bias_min: 15,
            daylight_bias_min: -60,
            standard: None,
            daylight: None,
        };
        assert_eq!(at(&india, utc(2025, 6, 1, 0, 0)), 330);
        let nepal = YearRules {
            bias_min: -345,
            ..india
        };
        assert_eq!(at(&nepal, utc(2025, 6, 1, 0, 0)), 345);
    }

    #[test]
    fn rule_evaluation_never_panics_and_gives_nothing_on_an_overflow() {
        let r = YearRules {
            bias_min: 0,
            standard_bias_min: 0,
            daylight_bias_min: -60,
            standard: Some(rule(10, 0, 5, 3)),
            daylight: Some(rule(3, 0, 5, 2)),
        };
        assert_eq!(r.offset_min_at(i32::MAX, 0), None);
        assert_eq!(rule(3, 0, 5, 2).local_us(i32::MIN), None);
        check("tz-rules-arbitrary", 20_000, |rng, _| {
            let mut t = || Transition {
                year: if rng.chance(0.3) {
                    rng.below(65_536) as u16
                } else {
                    0
                },
                month: rng.below(256) as u8,
                weekday: rng.below(256) as u8,
                day: rng.below(256) as u8,
                hour: rng.below(256) as u8,
                minute: rng.below(256) as u8,
                second: rng.below(256) as u8,
                millis: rng.below(65_536) as u16,
            };
            let (standard, daylight) = (Some(t()), Some(t()));
            let r = YearRules {
                bias_min: rng.edgy_i64() as i32,
                standard_bias_min: rng.edgy_i64() as i32,
                daylight_bias_min: rng.edgy_i64() as i32,
                standard,
                daylight,
            };
            let _ = r.offset_min_at(rng.edgy_i64() as i32, rng.edgy_i64());
            Ok(())
        });
    }

    /// A `SYSTEMTIME` field for the decoder properties: often inside its documented range (0 to `max`), sometimes at
    /// or just past its edges, sometimes anywhere.
    fn field(rng: &mut Rng, max: u16) -> u16 {
        match rng.below(4) {
            0 => [0, max, max.saturating_add(1), u16::MAX][rng.below(4) as usize],
            1 | 2 => rng.below(u64::from(max) + 2) as u16,
            _ => rng.below(65_536) as u16,
        }
    }

    fn arbitrary_system_time(rng: &mut Rng) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: if rng.chance(0.5) { 0 } else { field(rng, 2100) },
            wMonth: field(rng, 12),
            wDayOfWeek: field(rng, 6),
            wDay: field(rng, 31),
            wHour: field(rng, 23),
            wMinute: field(rng, 59),
            wSecond: field(rng, 59),
            wMilliseconds: field(rng, 999),
        }
    }

    /// A bias for the decoder properties: within a day, at its edges, or anywhere.
    fn arbitrary_bias(rng: &mut Rng) -> i32 {
        match rng.below(4) {
            0 => [0, 1440, -1440, 1441, -1441, i32::MIN, i32::MAX][rng.below(7) as usize],
            1 | 2 => rng.range_i64(-1500, 1500) as i32,
            _ => rng.next_u64() as i32,
        }
    }

    fn fields(st: &SYSTEMTIME) -> [u16; 8] {
        [
            st.wYear,
            st.wMonth,
            st.wDayOfWeek,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            st.wMilliseconds,
        ]
    }

    /// The decoder's oracle: whether `st` is a transition in the documented format of `TIME_ZONE_INFORMATION` (a
    /// recurring rule with a weekday and a week 1 to 5, or an absolute date with a day 1 to 31; a time of day).
    fn documented(st: &SYSTEMTIME) -> bool {
        let date = if st.wYear == 0 {
            st.wDayOfWeek <= 6 && (1..=5).contains(&st.wDay)
        } else {
            (1..=31).contains(&st.wDay)
        };
        (1..=12).contains(&st.wMonth)
            && date
            && st.wHour <= 23
            && st.wMinute <= 59
            && st.wSecond <= 59
            && st.wMilliseconds <= 999
    }

    /// One case of the rule decoder's properties (N4-WIN-05, conventions.md section 2.4): `transition` gives no
    /// transition for `wMonth` 0, accepts exactly the documented formats otherwise and keeps their fields; `rules_of`
    /// accepts exactly two readable dates, both given or neither, with every bias within a day; nothing panics, the
    /// evaluation of the accepted rules included.
    fn rule_decoder_case(rng: &mut Rng) -> std::result::Result<(), String> {
        let st = arbitrary_system_time(rng);
        match transition(&st) {
            Ok(None) if st.wMonth == 0 => {}
            Ok(Some(t)) if st.wMonth != 0 && documented(&st) => {
                // An absolute date keeps any weekday (not checked), so only a recurring rule's is compared.
                let weekday = if t.year == 0 {
                    u16::from(t.weekday)
                } else {
                    st.wDayOfWeek
                };
                let kept = [
                    t.year,
                    u16::from(t.month),
                    weekday,
                    u16::from(t.day),
                    u16::from(t.hour),
                    u16::from(t.minute),
                    u16::from(t.second),
                    t.millis,
                ];
                if kept != fields(&st) {
                    return Err(format!("{:?} read as {t:?}", fields(&st)));
                }
            }
            Err(_) if st.wMonth != 0 && !documented(&st) => {}
            other => return Err(format!("{:?} gave {other:?}", fields(&st))),
        }
        let tzi = TIME_ZONE_INFORMATION {
            Bias: arbitrary_bias(rng),
            StandardDate: arbitrary_system_time(rng),
            StandardBias: arbitrary_bias(rng),
            DaylightDate: arbitrary_system_time(rng),
            DaylightBias: arbitrary_bias(rng),
            ..Default::default()
        };
        let readable = |s: &SYSTEMTIME| s.wMonth == 0 || documented(s);
        let within = |b: i32| b.unsigned_abs() <= 24 * 60;
        let expected = readable(&tzi.StandardDate)
            && readable(&tzi.DaylightDate)
            && (tzi.StandardDate.wMonth == 0) == (tzi.DaylightDate.wMonth == 0)
            && [tzi.Bias, tzi.StandardBias, tzi.DaylightBias]
                .into_iter()
                .all(within);
        match rules_of(&tzi) {
            Ok(r) if expected => {
                let _ = r.offset_min_at(rng.edgy_i64() as i32, rng.edgy_i64());
                Ok(())
            }
            Err(_) if !expected => Ok(()),
            other => Err(format!(
                "dates {:?} {:?}, biases {} {} {}: {other:?}",
                fields(&tzi.StandardDate),
                fields(&tzi.DaylightDate),
                tzi.Bias,
                tzi.StandardBias,
                tzi.DaylightBias
            )),
        }
    }

    /// N4-WIN-05: the decoder of the rules Windows returns accepts exactly the documented formats (default tier).
    #[test]
    fn the_rule_decoder_accepts_exactly_the_documented_formats() {
        check("tz-rule-decoder-arbitrary", 20_000, |rng, _| {
            rule_decoder_case(rng)
        });
    }

    /// N4-WIN-05: the same property over 10^6 cases (slow tier, conventions.md section 2.4).
    #[test]
    fn slow_the_rule_decoder_survives_a_million_inputs() {
        check("tz-rule-decoder-campaign", 1_000_000, |rng, _| {
            rule_decoder_case(rng)
        });
    }

    #[test]
    fn os_conversions_never_panic_on_any_instant() {
        let zone = current().unwrap();
        check("tz-instants", 2_000, |rng, _| {
            let us = rng.edgy_i64();
            let _ = filetime_of_us(us).map(|ft| us_of_filetime(&ft));
            let _ = offset_min(&zone, us);
            Ok(())
        });
    }

    #[test]
    fn os_the_current_zone_is_listed_and_has_rules_for_every_year_from_2000_to_2035() {
        let here = current().unwrap();
        let key = here.key();
        assert!(!key.is_empty());
        let listed = by_key(&key).unwrap().unwrap();
        assert_eq!(listed.key(), key);
        for year in 2000..=2035 {
            rules_for_year(&here, year).unwrap();
        }
        assert!(offset_min(&here, utc(2026, 1, 15, 12, 0)).unwrap().abs() <= 14 * 60);
    }

    #[test]
    fn os_windows_lists_its_zones_once_each_with_readable_rules() {
        let all = zones().unwrap();
        assert!(all.len() > 50, "{} zones", all.len());
        let mut keys: Vec<String> = all.iter().map(Zone::key).collect();
        for k in [
            "UTC",
            "Pacific Standard Time",
            "W. Europe Standard Time",
            "India Standard Time",
        ] {
            assert!(keys.iter().any(|x| x == k), "{k}");
        }
        keys.sort();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n, "unique keys");
        for z in &all {
            for year in [2000, 2025, 2035] {
                let r = rules_for_year(z, year).unwrap();
                assert!(r.bias_min.abs() <= 14 * 60, "{z:?} {year}: {r:?}");
            }
        }
        assert!(by_key("perfy-test-no-such-zone").unwrap().is_none());
    }

    /// The offset of a zone just before and after an instant, in minutes east of UTC.
    fn around(key: &str, instant: i64) -> (i32, i32) {
        let z = by_key(key).unwrap().unwrap();
        (
            offset_min(&z, instant - US_PER_MIN).unwrap(),
            offset_min(&z, instant + US_PER_MIN).unwrap(),
        )
    }

    /// Windows' conversion across the 2025 daylight-saving transitions of zones in both hemispheres, with half- and
    /// quarter-hour offsets (transition instants from the zones' published rules).
    #[test]
    fn os_local_time_follows_the_2025_transitions_in_several_zones() {
        let cases = [
            // US Pacific: daylight from the 2nd Sunday of March 02:00 PST to the 1st Sunday of November 02:00 PDT.
            (
                "Pacific Standard Time",
                utc(2025, 3, 9, 10, 0),
                (-480, -420),
            ),
            (
                "Pacific Standard Time",
                utc(2025, 11, 2, 9, 0),
                (-420, -480),
            ),
            // EU: daylight from the last Sunday of March to the last Sunday of October, at 01:00 UTC.
            ("W. Europe Standard Time", utc(2025, 3, 30, 1, 0), (60, 120)),
            (
                "W. Europe Standard Time",
                utc(2025, 10, 26, 1, 0),
                (120, 60),
            ),
            // Sydney (southern hemisphere): daylight ends on the 1st Sunday of April 03:00 AEDT and starts on the
            // 1st Sunday of October 02:00 AEST.
            (
                "AUS Eastern Standard Time",
                utc(2025, 4, 5, 16, 0),
                (660, 600),
            ),
            (
                "AUS Eastern Standard Time",
                utc(2025, 10, 4, 16, 0),
                (600, 660),
            ),
            // Chatham Islands: +12:45 and +13:45, at New Zealand's transition instants.
            (
                "Chatham Islands Standard Time",
                utc(2025, 4, 5, 14, 0),
                (825, 765),
            ),
            (
                "Chatham Islands Standard Time",
                utc(2025, 9, 27, 14, 0),
                (765, 825),
            ),
            // No daylight time: +05:30 and +05:45.
            ("India Standard Time", utc(2025, 3, 30, 1, 0), (330, 330)),
            ("Nepal Standard Time", utc(2025, 10, 26, 1, 0), (345, 345)),
            ("UTC", utc(2025, 3, 30, 1, 0), (0, 0)),
        ];
        for (key, instant, expected) in cases {
            assert_eq!(around(key, instant), expected, "{key} at {instant}");
        }
    }

    /// Dynamic daylight-saving rules: Brasilia kept daylight time until February 2019 and none since, so the rules
    /// of 2018 and of 2025 differ, and so do the offsets in December.
    #[test]
    fn os_a_zone_whose_rules_changed_gets_each_years_own_rules() {
        let z = by_key("E. South America Standard Time").unwrap().unwrap();
        assert!(rules_for_year(&z, 2018).unwrap().has_daylight());
        assert!(!rules_for_year(&z, 2025).unwrap().has_daylight());
        assert_eq!(offset_min(&z, utc(2018, 12, 15, 12, 0)).unwrap(), -120);
        assert_eq!(offset_min(&z, utc(2025, 12, 15, 12, 0)).unwrap(), -180);
    }

    /// A copy of a listed zone with "Adjust for daylight saving time automatically" off, as the setting leaves the
    /// zone of [`current`]: the flag set and the transition dates zeroed (*inferred*,
    /// [`Zone::daylight_adjustment_disabled`]).
    fn with_daylight_adjustment_off(key: &str) -> Zone {
        let mut z = by_key(key).unwrap().unwrap();
        z.tzi.dynamic_daylight_time_disabled = 1;
        z.tzi.standard_date = SYSTEMTIME::default();
        z.tzi.daylight_date = SYSTEMTIME::default();
        z
    }

    /// N4-WIN-01 (BC-2661): with the setting off, a zone keeps its base bias all year, in the conversion and in the
    /// year rules alike, as Windows' clock does. Windows' year rules and its Ex conversion keep daylight time there
    /// (Pacific time in July: UTC-07:00, measured 2026-11-01), which the old code returned.
    #[test]
    fn os_with_daylight_adjustment_off_a_zone_keeps_its_base_bias_all_year() {
        let (january, july) = (utc(2025, 1, 15, 12, 0), utc(2025, 7, 1, 12, 0));
        for (key, offset) in [
            ("Pacific Standard Time", -480),
            ("W. Europe Standard Time", 60),
            ("AUS Eastern Standard Time", 600),
            ("India Standard Time", 330),
        ] {
            let z = with_daylight_adjustment_off(key);
            assert!(z.daylight_adjustment_disabled(), "{key}");
            for t in [january, july, utc(2018, 12, 15, 12, 0)] {
                assert_eq!(offset_min(&z, t).unwrap(), offset, "{key} at {t}");
            }
            let r = rules_for_year(&z, 2025).unwrap();
            assert!(!r.has_daylight(), "{key}: {r:?}");
            assert_eq!(r, z.own_rules().unwrap(), "{key}");
            assert_eq!(rules_for_year(&z, 2018).unwrap(), r, "{key}: every year");
            for t in [january, july] {
                assert_eq!(r.offset_min_at(2025, t), Some(offset), "{key} at {t}");
            }
        }
    }

    /// With the flag set and the dates as Windows lists them, a zone's own fields are its fixed registry rules: both
    /// Windows conversions give the same local time in every zone, so the setting changes only what its zeroed
    /// dates change. Pacific time keeps daylight time, and Brasilia's fixed rule (none since 2019) also applies to
    /// 2018 ("a fixed set of transition dates", Microsoft Learn on `DynamicDaylightTimeDisabled`, from knowledge).
    #[test]
    fn os_with_the_flag_set_and_the_listed_dates_both_conversions_agree_in_every_zone() {
        let instants = [
            utc(2018, 12, 15, 12, 0),
            utc(2025, 1, 15, 12, 0),
            utc(2025, 7, 1, 12, 0),
        ];
        let mut checked = 0;
        for mut z in zones().unwrap() {
            z.tzi.dynamic_daylight_time_disabled = 1;
            for t in instants {
                let u = system_time_of_us(t).unwrap();
                let own = us_of_system_time(&local_by_own_fields(&z.tzi, &u).unwrap()).unwrap();
                let registry =
                    us_of_system_time(&local_by_registry_rules(&z.tzi, &u).unwrap()).unwrap();
                assert_eq!(own, registry, "{} at {t}", z.key());
                checked += 1;
            }
        }
        assert!(checked > 150, "{checked}");
        let mut pacific = by_key("Pacific Standard Time").unwrap().unwrap();
        pacific.tzi.dynamic_daylight_time_disabled = 1;
        assert_eq!(offset_min(&pacific, instants[2]).unwrap(), -420);
        let mut brasilia = by_key("E. South America Standard Time").unwrap().unwrap();
        brasilia.tzi.dynamic_daylight_time_disabled = 1;
        assert_eq!(offset_min(&brasilia, instants[0]).unwrap(), -180);
        assert!(!rules_for_year(&brasilia, 2018).unwrap().has_daylight());
    }

    /// The rules Windows gives for the US Pacific and Sydney zones in 2025: the published rules in Windows' format.
    #[test]
    fn os_the_2025_rules_of_two_zones_are_their_published_rules() {
        let pacific =
            rules_for_year(&by_key("Pacific Standard Time").unwrap().unwrap(), 2025).unwrap();
        assert_eq!((pacific.bias_min, pacific.daylight_bias_min), (480, -60));
        let d = pacific.daylight.unwrap();
        assert_eq!(
            (d.month, d.weekday, d.day, d.hour),
            (3, 0, 2, 2),
            "2nd Sunday of March, 02:00"
        );
        let s = pacific.standard.unwrap();
        assert_eq!(
            (s.month, s.weekday, s.day, s.hour),
            (11, 0, 1, 2),
            "1st Sunday of November, 02:00"
        );
        let sydney =
            rules_for_year(&by_key("AUS Eastern Standard Time").unwrap().unwrap(), 2025).unwrap();
        assert_eq!(sydney.bias_min, -600);
        let d = sydney.daylight.unwrap();
        assert_eq!(
            (d.month, d.weekday, d.day, d.hour),
            (10, 0, 1, 2),
            "1st Sunday of October, 02:00"
        );
        let s = sydney.standard.unwrap();
        assert_eq!(
            (s.month, s.weekday, s.day, s.hour),
            (4, 0, 1, 3),
            "1st Sunday of April, 03:00"
        );
        let india = rules_for_year(&by_key("India Standard Time").unwrap().unwrap(), 2025).unwrap();
        assert!(!india.has_daylight());
        assert_eq!(india.bias_min, -330);
    }

    /// Fault: instants outside the SYSTEMTIME range are errors, never panics.
    #[test]
    fn os_instants_outside_the_range_of_windows_are_errors() {
        let z = current().unwrap();
        for us in [
            i64::MIN,
            i64::MAX,
            utc(1500, 1, 1, 0, 0),
            utc(40_000, 1, 1, 0, 0),
        ] {
            assert!(to_local_us(&z, us).is_err(), "{us}");
        }
        let sub = to_local_us(&z, utc(2025, 6, 1, 0, 0) + 123).unwrap();
        assert_eq!(
            sub.rem_euclid(1_000),
            123,
            "the sub-millisecond part is carried over"
        );
    }

    /// The pure evaluation of a year's rules ([`YearRules::offset_min_at`]) equals Windows' own conversion for every
    /// zone Windows lists, every year from 1970 to 2060 (N4-WIN-02: the window's planned cache starts in 1996), at
    /// each transition (1 us, 1 min and 1 h before and after) and at 10 seeded instants per year, outside the first
    /// and last 7 days of the year.
    #[test]
    fn os_the_rules_of_each_year_give_windows_offsets_in_every_zone() {
        let mut checked = 0u64;
        for z in zones().unwrap() {
            for year in 1970u16..=2060 {
                let r = rules_for_year(&z, year).unwrap();
                let y = i64::from(year);
                let (lo, hi) = (utc(y, 1, 8, 0, 0), utc(y, 12, 25, 0, 0));
                let mut rng = perfy_testkit::rng::Rng::new(u64::from(year));
                let mut instants: Vec<i64> = (0..10).map(|_| rng.range_i64(lo, hi - 1)).collect();
                if let (Some(s), Some(d)) = (r.standard, r.daylight) {
                    let std_bias = i64::from(r.bias_min + r.standard_bias_min) * US_PER_MIN;
                    let dst_bias = i64::from(r.bias_min + r.daylight_bias_min) * US_PER_MIN;
                    let y32 = i32::from(year);
                    for t in [
                        d.local_us(y32).unwrap() + std_bias,
                        s.local_us(y32).unwrap() + dst_bias,
                    ] {
                        for dt in [
                            -3_600_000_000,
                            -US_PER_MIN,
                            -1,
                            0,
                            US_PER_MIN,
                            3_600_000_000,
                        ] {
                            instants.push(t + dt);
                        }
                    }
                }
                for t in instants.into_iter().filter(|t| (lo..hi).contains(t)) {
                    let windows = offset_min(&z, t).unwrap();
                    assert_eq!(
                        r.offset_min_at(i32::from(year), t),
                        Some(windows),
                        "{} at {t}",
                        z.key()
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 10_000, "{checked}");
    }
}
