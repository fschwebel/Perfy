//! Time zones for display (docs/design/ui.md §5, conventions §7.2): stored time is UTC; the UI converts it to local
//! time with Windows-style transition rules (`TIME_ZONE_INFORMATION`: a bias and two "n-th weekday of a month at a
//! local time" rules). Rules come from a compiled-in table of European zone names; the production zone name is read
//! from `HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation\TimeZoneKeyName`. An unknown zone falls back to
//! UTC and says so (no API in `perfy-win` reads the zone's rule data yet; open point M5).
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

/// A time zone: UTC = local + `bias_min` (Windows convention), with optional daylight saving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeZone {
    /// The Windows zone name (`W. Europe Standard Time`) or `UTC`.
    pub name: String,
    pub bias_min: i32,
    pub daylight: Option<Daylight>,
    /// True when the zone was not recognised and UTC is used instead.
    pub fallback: bool,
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
    ("W. Europe Standard Time", -60, true),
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
            },
            None => TimeZone {
                fallback: true,
                ..TimeZone::utc()
            },
        }
    }

    /// The system's zone (production): its Windows name read from the registry, mapped through the table.
    pub fn system() -> TimeZone {
        let name = perfy_win::reg::hklm_strings(
            r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
            "TimeZoneKeyName",
        )
        .ok()
        .flatten()
        .and_then(|v| v.into_iter().next());
        match name {
            Some(n) => TimeZone::by_windows_name(&n),
            None => TimeZone {
                fallback: true,
                ..TimeZone::utc()
            },
        }
    }

    /// The offset to add to UTC at instant `utc_us` (µs since 1970), in minutes, and whether daylight time applies.
    pub fn offset_at(&self, utc_us: i64) -> (i32, bool) {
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
    fn paris_switches_on_the_last_sundays_of_march_and_october_2026() {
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
        let paris = TimeZone::by_windows_name("W. Europe Standard Time");
        let utc = TimeZone::utc();
        for us in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
            for tz in [&paris, &utc] {
                let (offset, _) = tz.offset_at(us);
                assert!(offset.abs() <= 24 * 60, "{us}: {offset}");
                let local = civil(tz.to_local_us(us));
                assert!((1..=12).contains(&local.month), "{us}: {local:?}");
                assert!((1..=31).contains(&local.day), "{us}: {local:?}");
            }
        }
    }

    #[test]
    fn an_unknown_zone_falls_back_to_utc() {
        let tz = TimeZone::by_windows_name("Nowhere Standard Time");
        assert!(tz.fallback);
        assert_eq!(tz.offset_at(utc(2026, 7, 1, 12, 0)), (0, false));
    }

    #[test]
    fn os_the_system_zone_is_read_without_error() {
        // Any name is fine; reading must not fail on Windows 11.
        let tz = TimeZone::system();
        assert!(!tz.name.is_empty());
    }
}
