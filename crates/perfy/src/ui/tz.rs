//! Time zones for display (docs/design/ui.md §5, conventions §7.2): stored time is UTC; the UI converts it to local
//! time with Windows-style transition rules (`TIME_ZONE_INFORMATION`: a bias and two "n-th weekday of a month at a
//! local time" rules). Rules come from a compiled-in table of European zone names; the production zone name is read
//! from `HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation\TimeZoneKeyName`, and with "Adjust for daylight
//! saving time automatically" off the zone keeps its base bias all year, as Windows' clock does (BC-2661). PG-04:
//! the system zone follows Windows' own conversion (`perfy_win::tz::offset_min`: every Windows zone, its dynamic
//! daylight-saving rules of each year and the setting); the table is used for a named zone (tests, the
//! gallery) and when Windows' zone cannot be read. An unknown zone without Windows' rules falls back to UTC and
//! says so.
//!
//! Local time near a backward transition is ambiguous (the repeated hour); conversion is UTC → local only, so the
//! UI never has to resolve it, and the formatted time marks the second occurrence with the zone's standard
//! abbreviation where the caller asks for it.

/// Microseconds per minute.
const US_PER_MIN: i64 = 60_000_000;
/// Microseconds per day.
const US_PER_DAY: i64 = 86_400_000_000;

/// A transition rule: the `week`-th `weekday` of `month` (week 5 = the last one) at `hour:minute` local time, as in
/// a Windows `SYSTEMTIME` with `wYear` = 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionRule {
    /// 1 to 12.
    pub month: u8,
    /// 1 to 5; 5 means the last such weekday of the month.
    pub week: u8,
    /// 0 = Sunday to 6 = Saturday.
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
}

/// Daylight-saving rules of a zone: when daylight time starts (in local standard time) and ends (in local daylight
/// time), and its extra bias.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Daylight {
    pub start: TransitionRule,
    pub end: TransitionRule,
    /// Added to the base bias during daylight time, in minutes (−60 for the EU rule).
    pub bias_min: i32,
}

/// A time zone: UTC = local + `bias_min` (Windows convention), with optional daylight saving; the system zone also
/// carries Windows' zone ([`WindowsZone`], PG-04), whose conversion it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeZone {
    /// The Windows zone name (`W. Europe Standard Time`) or `UTC`.
    pub name: String,
    pub bias_min: i32,
    pub daylight: Option<Daylight>,
    /// True when the zone was not recognised and UTC is used instead.
    pub fallback: bool,
    /// Windows' zone, for the system zone: its offsets come from Windows' conversion; `None` for a zone of the
    /// table (and when Windows' zone cannot be read).
    pub windows: Option<WindowsZone>,
}

/// The Windows zone a [`TimeZone`] follows (PG-04): Windows' own conversion of each instant
/// (`perfy_win::tz::offset_min`), which applies the zone's dynamic daylight-saving rules of the instant's year and
/// "Adjust for daylight saving time automatically", and the standard offset of the year it was read, which tells
/// daylight time apart.
#[derive(Clone, Copy)]
pub struct WindowsZone {
    zone: perfy_win::tz::Zone,
    /// Minutes east of UTC in standard time: -(bias + standard bias) of the rules of the year it was read.
    standard_min: i32,
}

impl WindowsZone {
    /// The zone Windows uses now, with its standard offset of `year`; `None` when either cannot be read.
    pub fn current(year: u16) -> Option<WindowsZone> {
        WindowsZone::of(perfy_win::tz::current().ok()?, year)
    }

    /// The Windows zone with registry key `key` (`Pacific Standard Time`), with its standard offset of `year`;
    /// `None` when Windows knows no such zone or its rules cannot be read.
    pub fn by_key(key: &str, year: u16) -> Option<WindowsZone> {
        WindowsZone::of(perfy_win::tz::by_key(key).ok()??, year)
    }

    fn of(zone: perfy_win::tz::Zone, year: u16) -> Option<WindowsZone> {
        let rules = perfy_win::tz::rules_for_year(&zone, year).ok()?;
        let standard_min = rules
            .bias_min
            .checked_add(rules.standard_bias_min)?
            .checked_neg()?;
        Some(WindowsZone { zone, standard_min })
    }

    /// The zone's registry key name (`W. Europe Standard Time`).
    pub fn key(&self) -> String {
        self.zone.key()
    }

    /// Windows' offset at `utc_us`, minutes east of UTC, and whether it is daylight time; `None` outside the years
    /// Windows converts (1601 to 30827) or when the conversion fails.
    fn offset_at(&self, utc_us: i64) -> Option<(i32, bool)> {
        let offset = perfy_win::tz::offset_min(&self.zone, utc_us).ok()?;
        Some((offset, offset != self.standard_min))
    }
}

impl PartialEq for WindowsZone {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key() && self.standard_min == other.standard_min
    }
}

impl Eq for WindowsZone {}

impl std::fmt::Debug for WindowsZone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsZone")
            .field("key", &self.key())
            .field("standard_min", &self.standard_min)
            .finish()
    }
}

/// The EU rule: daylight time from the last Sunday of March to the last Sunday of October, switching at 01:00 UTC.
fn eu_daylight(bias_min: i32) -> Daylight {
    // Local standard time of 01:00 UTC is 01:00 − bias; local daylight time adds one hour.
    let std_hour = u8::try_from((60 - bias_min) / 60).unwrap_or(1);
    Daylight {
        start: TransitionRule {
            month: 3,
            week: 5,
            weekday: 0,
            hour: std_hour,
            minute: 0,
        },
        end: TransitionRule {
            month: 10,
            week: 5,
            weekday: 0,
            hour: std_hour.saturating_add(1),
            minute: 0,
        },
        bias_min: -60,
    }
}

/// Compiled-in zones: (Windows name, bias in minutes, follows the EU daylight rule).
const ZONES: [(&str, i32, bool); 11] = [
    ("UTC", 0, false),
    ("Greenwich Standard Time", 0, false),
    ("GMT Standard Time", 0, true),
    ("W. Europe Standard Time", -60, true),
    ("Romance Standard Time", -60, true),
    ("Central Europe Standard Time", -60, true),
    ("Central European Standard Time", -60, true),
    ("E. Europe Standard Time", -120, true),
    ("FLE Standard Time", -120, true),
    ("GTB Standard Time", -120, true),
    ("Russian Standard Time", -180, false),
];

impl TimeZone {
    /// Coordinated Universal Time.
    pub fn utc() -> TimeZone {
        TimeZone {
            name: "UTC".to_owned(),
            bias_min: 0,
            daylight: None,
            fallback: false,
            windows: None,
        }
    }

    /// The zone with this Windows name from the compiled-in table, or UTC marked as a fallback.
    pub fn by_windows_name(name: &str) -> TimeZone {
        match ZONES.iter().find(|(n, _, _)| *n == name) {
            Some(&(n, bias, eu)) => TimeZone {
                name: n.to_owned(),
                bias_min: bias,
                daylight: eu.then(|| eu_daylight(bias)),
                fallback: false,
                windows: None,
            },
            None => TimeZone {
                fallback: true,
                ..TimeZone::utc()
            },
        }
    }

    /// The system's zone (production): Windows' zone and conversion (PG-04, [`WindowsZone`]), named by its key;
    /// else its Windows name read from the registry, mapped through the table, without daylight time when Windows
    /// keeps the zone on its base bias all year ([`daylight_time_off`]).
    pub fn system() -> TimeZone {
        let now_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_micros()).ok())
            .unwrap_or(0);
        let year = civil_from_days(now_us.div_euclid(US_PER_DAY)).0;
        let windows = u16::try_from(year).ok().and_then(WindowsZone::current);
        TimeZone::system_table().with_windows(windows)
    }

    /// This zone following `windows` (PG-04): named by Windows' key, its offsets from Windows' conversion, the
    /// table's rule kept for the instants Windows does not convert; unchanged with `None`.
    pub fn with_windows(self, windows: Option<WindowsZone>) -> TimeZone {
        match windows {
            Some(w) => TimeZone {
                name: w.key(),
                bias_min: -w.standard_min,
                fallback: false,
                windows: Some(w),
                ..self
            },
            None => self,
        }
    }

    /// The system's zone from the table only: [`TimeZone::system`] before PG-04.
    fn system_table() -> TimeZone {
        let name = perfy_win::reg::hklm_strings(
            r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
            "TimeZoneKeyName",
        )
        .ok()
        .flatten()
        .and_then(|v| v.into_iter().next());
        TimeZone::system_with(name.as_deref(), daylight_time_off())
    }

    /// The zone of the Windows name `name` (`None`: the registry gave none, UTC marked as a fallback), on its base
    /// bias all year when `base_bias_all_year` ([`keeps_base_bias`]). [`TimeZone::system`]'s decision over its
    /// inputs, so that a test can give it the setting the machine does not have (N4-DSR-E-01).
    fn system_with(name: Option<&str>, base_bias_all_year: bool) -> TimeZone {
        let zone = match name {
            Some(n) => TimeZone::by_windows_name(n),
            None => TimeZone {
                fallback: true,
                ..TimeZone::utc()
            },
        };
        zone.with_daylight_time(!base_bias_all_year)
    }

    /// This zone, or with `on` false the same zone on its base bias all year (BC-2661: Windows' clock with "Adjust
    /// for daylight saving time automatically" off).
    pub fn with_daylight_time(self, on: bool) -> TimeZone {
        if on {
            self
        } else {
            TimeZone {
                daylight: None,
                ..self
            }
        }
    }

    /// The offset to add to UTC at instant `utc_us` (µs since 1970), in minutes, and whether daylight time applies.
    pub fn offset_at(&self, utc_us: i64) -> (i32, bool) {
        if let Some(found) = self.windows.as_ref().and_then(|w| w.offset_at(utc_us)) {
            return found;
        }
        let Some(d) = self.daylight else {
            return (-self.bias_min, false);
        };
        let year = civil_from_days(utc_us.div_euclid(US_PER_DAY)).0;
        let std_offset = i64::from(self.bias_min);
        let dst_offset = std_offset + i64::from(d.bias_min);
        // Start is given in local standard time, end in local daylight time; UTC = local + bias.
        let start = rule_local_us(year, d.start).saturating_add(std_offset * US_PER_MIN);
        let end = rule_local_us(year, d.end).saturating_add(dst_offset * US_PER_MIN);
        let dst = if start < end {
            utc_us >= start && utc_us < end
        } else {
            utc_us >= start || utc_us < end
        };
        let bias = if dst { dst_offset } else { std_offset };
        (i32::try_from(-bias).unwrap_or(0), dst)
    }

    /// Local wall-clock time (µs since 1970 in local time) of the UTC instant.
    pub fn to_local_us(&self, utc_us: i64) -> i64 {
        let (offset, _) = self.offset_at(utc_us);
        utc_us.saturating_add(i64::from(offset) * US_PER_MIN)
    }
}

/// Whether Windows keeps the current zone on its base bias all year: "Adjust for daylight saving time
/// automatically" is off and the zone's own fields have no daylight time (`perfy_win::tz::Zone::own_rules`, which
/// Windows' clock follows then). False when the zone cannot be read: the table's rule stays.
fn daylight_time_off() -> bool {
    perfy_win::tz::current()
        .is_ok_and(|z| keeps_base_bias(z.daylight_adjustment_disabled(), z.own_rules().ok()))
}

/// Whether Windows' clock keeps a zone on its base bias all year: the setting is off (`disabled`) and the zone's own
/// fields (`own`; `None` when they cannot be read, and the table's rule stays) have no daylight time.
fn keeps_base_bias(disabled: bool, own: Option<perfy_win::tz::YearRules>) -> bool {
    disabled && own.is_some_and(|r| !r.has_daylight())
}

/// Local time (µs since 1970, local) of a rule in `year`.
fn rule_local_us(year: i64, r: TransitionRule) -> i64 {
    let month = i64::from(r.month.clamp(1, 12));
    let first = days_from_civil(year, month, 1);
    // 1970-01-01 was a Thursday (weekday 4).
    let first_wd = (first + 4).rem_euclid(7);
    let mut day = 1
        + (i64::from(r.weekday) - first_wd).rem_euclid(7)
        + 7 * (i64::from(r.week.clamp(1, 5)) - 1);
    let len = days_in_month(year, month);
    while day > len {
        day -= 7;
    }
    let days = days_from_civil(year, month, day);
    // The year of an instant read from the pipe may be any of about +-292 000: saturate (BC-761).
    days.saturating_mul(US_PER_DAY)
        .saturating_add((i64::from(r.hour) * 60 + i64::from(r.minute)) * US_PER_MIN)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The (year, month, day) of a day count since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Broken-down local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

/// Splits µs since 1970 (any zone) into calendar fields.
pub fn civil(us: i64) -> Civil {
    let days = us.div_euclid(US_PER_DAY);
    let rem = us.rem_euclid(US_PER_DAY) / 1_000_000;
    let (year, month, day) = civil_from_days(days);
    Civil {
        year,
        month,
        day,
        hour: rem / 3600,
        minute: rem / 60 % 60,
        second: rem % 60,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        (days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60) * 1_000_000
    }

    #[test]
    fn civil_dates_round_trip() {
        for days in [-1_000_000, -1, 0, 1, 20_000, 20_730, 2_000_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2026, 10, 4), 20_730);
    }

    #[test]
    fn berlin_switches_on_the_last_sundays_of_march_and_october_2026() {
        let tz = TimeZone::by_windows_name("W. Europe Standard Time");
        assert!(!tz.fallback);
        // 2026-03-29 01:00 UTC: start of daylight time.
        assert_eq!(tz.offset_at(utc(2026, 3, 29, 0, 59)), (60, false));
        assert_eq!(tz.offset_at(utc(2026, 3, 29, 1, 0)), (120, true));
        // 2026-10-25 01:00 UTC: end of daylight time.
        assert_eq!(tz.offset_at(utc(2026, 10, 25, 0, 59)), (120, true));
        assert_eq!(tz.offset_at(utc(2026, 10, 25, 1, 0)), (60, false));
    }

    #[test]
    fn the_hour_before_the_october_switch_occurs_twice_in_local_time() {
        let tz = TimeZone::by_windows_name("W. Europe Standard Time");
        // 00:30 UTC and 01:30 UTC are both 02:30 local.
        let a = civil(tz.to_local_us(utc(2026, 10, 25, 0, 30)));
        let b = civil(tz.to_local_us(utc(2026, 10, 25, 1, 30)));
        assert_eq!((a.hour, a.minute), (2, 30));
        assert_eq!(a, b);
    }

    /// BC-761: an instant read from the pipe may be any `i64`; no time function may overflow on it.
    #[test]
    fn extreme_instants_never_overflow() {
        let berlin = TimeZone::by_windows_name("W. Europe Standard Time");
        let utc = TimeZone::utc();
        for us in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
            for tz in [&berlin, &utc] {
                let (offset, _) = tz.offset_at(us);
                assert!(offset.abs() <= 24 * 60, "{us}: {offset}");
                let local = civil(tz.to_local_us(us));
                assert!((1..=12).contains(&local.month), "{us}: {local:?}");
                assert!((1..=31).contains(&local.day), "{us}: {local:?}");
            }
        }
    }

    /// BC-2661 (N4-WIN-01): with "Adjust for daylight saving time automatically" off, Windows' clock keeps the zone
    /// on its base bias all year, and so does the window; with the setting on, the table's rule applies.
    #[test]
    fn without_daylight_time_a_zone_keeps_its_base_bias_all_year() {
        let off = TimeZone::by_windows_name("W. Europe Standard Time").with_daylight_time(false);
        assert_eq!(off.name, "W. Europe Standard Time");
        assert!(!off.fallback);
        for t in [utc(2026, 1, 15, 12, 0), utc(2026, 7, 1, 12, 0)] {
            assert_eq!(off.offset_at(t), (60, false), "{t}");
        }
        let on = TimeZone::by_windows_name("W. Europe Standard Time").with_daylight_time(true);
        assert_eq!(on.offset_at(utc(2026, 7, 1, 12, 0)), (120, true));
    }

    /// W. Europe Standard Time's offset on 2026-07-01 as [`TimeZone::system`] decides it from the setting (`disabled`)
    /// and the zone's own fields (`own`).
    fn berlin_in_july(disabled: bool, own: Option<perfy_win::tz::YearRules>) -> (i32, bool) {
        TimeZone::system_with(
            Some("W. Europe Standard Time"),
            keeps_base_bias(disabled, own),
        )
        .offset_at(utc(2026, 7, 1, 12, 0))
    }

    /// The zone's own fields for Berlin, with or without its daylight transitions (the last Sunday of March and of
    /// October).
    fn berlin_own_fields(daylight: bool) -> perfy_win::tz::YearRules {
        let last_sunday = |month| perfy_win::tz::Transition {
            year: 0,
            month,
            weekday: 0,
            day: 5,
            hour: 2,
            minute: 0,
            second: 0,
            millis: 0,
        };
        perfy_win::tz::YearRules {
            bias_min: -60,
            standard_bias_min: 0,
            daylight_bias_min: -60,
            standard: daylight.then(|| last_sunday(10)),
            daylight: daylight.then(|| last_sunday(3)),
        }
    }

    /// N4-DSR-E-01 (BC-2661): with the setting off and no daylight time in the zone's own fields, the window keeps
    /// the base bias in July, as Windows' clock does.
    #[test]
    fn with_the_setting_off_and_no_own_daylight_time_the_window_keeps_the_base_bias() {
        assert_eq!(
            berlin_in_july(true, Some(berlin_own_fields(false))),
            (60, false)
        );
    }

    /// N4-DSR-E-01: with the setting off but daylight transitions in the zone's own fields, the table's rule stays.
    #[test]
    fn with_the_setting_off_and_own_daylight_time_the_table_rule_stays() {
        assert_eq!(
            berlin_in_july(true, Some(berlin_own_fields(true))),
            (120, true)
        );
    }

    /// N4-DSR-E-01: with the setting on (the default), the table's rule applies.
    #[test]
    fn with_the_setting_on_the_table_rule_stays() {
        assert_eq!(
            berlin_in_july(false, Some(berlin_own_fields(false))),
            (120, true)
        );
    }

    /// N4-DSR-E-01: when the zone's own fields cannot be read, the table's rule stays.
    #[test]
    fn when_the_own_fields_cannot_be_read_the_table_rule_stays() {
        assert_eq!(berlin_in_july(true, None), (120, true));
    }

    /// Without a zone name from the registry, the window uses UTC marked as a fallback, whatever the setting.
    #[test]
    fn without_a_zone_name_the_window_falls_back_to_utc() {
        for base in [false, true] {
            let tz = TimeZone::system_with(None, base);
            assert!(tz.fallback);
            assert_eq!(tz.offset_at(utc(2026, 7, 1, 12, 0)), (0, false));
        }
    }

    /// The daylight-time check's inputs read without an error on Windows 11 (a read error would keep the table's
    /// rule without a word), whatever the setting.
    #[test]
    fn os_the_daylight_setting_is_read_without_error() {
        let z = perfy_win::tz::current().unwrap();
        z.own_rules().unwrap();
        let _ = daylight_time_off();
    }

    #[test]
    fn an_unknown_zone_falls_back_to_utc() {
        let tz = TimeZone::by_windows_name("Nowhere Standard Time");
        assert!(tz.fallback);
        assert_eq!(tz.offset_at(utc(2026, 7, 1, 12, 0)), (0, false));
    }

    /// PG-04: the system zone follows Windows' own conversion at every instant Windows converts (2000 to 2040,
    /// both sides of each year's transitions), is named by Windows' key, and an instant Windows does not convert
    /// still gets an offset without a panic.
    #[test]
    fn os_the_system_zone_follows_windows_conversion() {
        let tz = TimeZone::system();
        let windows = perfy_win::tz::current().unwrap();
        assert_eq!(tz.name, windows.key());
        assert!(tz.windows.is_some() && !tz.fallback);
        for year in 2000..=2040 {
            for month in 1..=12 {
                for day in [1, 15, 28] {
                    let t = utc(year, month, day, 12, 0);
                    let expected = perfy_win::tz::offset_min(&windows, t).unwrap();
                    assert_eq!(tz.offset_at(t).0, expected, "{year}-{month}-{day}");
                }
            }
        }
        for us in [i64::MIN, -1_000_000_000_000_000_000, i64::MAX] {
            let (offset, _) = tz.offset_at(us);
            assert!(offset.abs() <= 24 * 60, "{us}: {offset}");
        }
    }

    /// PG-04: a zone outside Perfy's table (the table has only European zones, and any other fell back to UTC)
    /// follows Windows' rules: Pacific time is UTC-08:00 in January and UTC-07:00, daylight time, in July 2026.
    #[test]
    fn os_a_zone_outside_the_table_follows_windows_rules() {
        let pacific = TimeZone::by_windows_name("Pacific Standard Time")
            .with_windows(WindowsZone::by_key("Pacific Standard Time", 2026));
        assert!(!pacific.fallback);
        assert_eq!(pacific.name, "Pacific Standard Time");
        assert_eq!(pacific.offset_at(utc(2026, 1, 15, 12, 0)), (-480, false));
        assert_eq!(pacific.offset_at(utc(2026, 7, 15, 12, 0)), (-420, true));
        assert_eq!(
            TimeZone::utc().with_windows(None),
            TimeZone::utc(),
            "no Windows zone: unchanged"
        );
    }

    #[test]
    fn os_the_system_zone_is_read_without_error() {
        // Any name is fine; reading must not fail on Windows 11.
        let tz = TimeZone::system();
        assert!(!tz.name.is_empty());
    }
}
