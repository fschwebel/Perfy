//! Civil dates (proleptic Gregorian, UTC) for as-of dates, BIOS ages, fact expiry and watch windows.
//!
//! The advisor never reads the clock: "today" is the `now` timestamp of the inputs (conventions.md §7.3).

use perfy_model::time::Timestamp;
use std::fmt;

/// Microseconds per day.
const DAY_US: i64 = 86_400_000_000;
/// Days kept in range so that every conversion below stays far from overflow (about ±27 000 years).
const MAX_DAYS: i64 = 10_000_000;

/// A calendar date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

impl Date {
    /// The date, when `month` and `day` exist in `year`.
    pub fn new(year: i32, month: u8, day: u8) -> Option<Date> {
        let valid = (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month)
            && (-9999..=9999).contains(&year);
        valid.then_some(Date { year, month, day })
    }

    pub fn year(self) -> i32 {
        self.year
    }

    pub fn month(self) -> u8 {
        self.month
    }

    pub fn day(self) -> u8 {
        self.day
    }

    /// The UTC date of `ts`.
    pub fn of(ts: Timestamp) -> Date {
        Date::from_days(ts.micros().div_euclid(DAY_US))
    }

    /// Midnight UTC at the start of this date.
    pub fn start(self) -> Timestamp {
        Timestamp::from_micros(self.days().saturating_mul(DAY_US))
    }

    /// Days since 1970-01-01 (negative before).
    #[allow(clippy::arithmetic_side_effects)] // year is within ±9999, so every term is small
    pub fn days(self) -> i64 {
        // Howard Hinnant's days_from_civil.
        let m = i64::from(self.month);
        let d = i64::from(self.day);
        let y = i64::from(self.year) - i64::from(m <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The date `days` after 1970-01-01, clamped to ±10 000 000 days.
    #[allow(clippy::arithmetic_side_effects)] // z is clamped, so every term is small
    pub fn from_days(days: i64) -> Date {
        // Howard Hinnant's civil_from_days.
        let z = days.clamp(-MAX_DAYS, MAX_DAYS) + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Date {
            year: i32::try_from(year.clamp(-9999, 9999)).unwrap_or(0),
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
        }
    }

    /// The date `n` days later (earlier when negative).
    pub fn add_days(self, n: i64) -> Date {
        Date::from_days(self.days().saturating_add(n))
    }

    /// Days from `earlier` to `self` (negative when `earlier` is later).
    pub fn days_since(self, earlier: Date) -> i64 {
        self.days().saturating_sub(earlier.days())
    }

    /// `YYYY-MM-DD` (ISO 8601), `MM/DD/YYYY` (the SMBIOS BIOS date) or `YYYYMMDD` (WMI dates without time).
    pub fn parse(text: &str) -> Option<Date> {
        let t = text.trim();
        let num = |s: &str| -> Option<u32> {
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse().ok())
                .flatten()
        };
        let build = |y: u32, m: u32, d: u32| {
            Date::new(
                i32::try_from(y).ok()?,
                u8::try_from(m).ok()?,
                u8::try_from(d).ok()?,
            )
        };
        let parts: Vec<&str> = t.split(['-', '/']).collect();
        match parts.as_slice() {
            [y, m, d] if t.contains('-') && y.len() == 4 => build(num(y)?, num(m)?, num(d)?),
            [m, d, y] if t.contains('/') && y.len() == 4 => build(num(y)?, num(m)?, num(d)?),
            [all] if all.len() == 8 => build(
                num(all.get(..4)?)?,
                num(all.get(4..6)?)?,
                num(all.get(6..)?)?,
            ),
            _ => None,
        }
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// The days of `from`..`to` after what happened in them: "from 2026-10-23 to 2026-11-22", "on 2026-11-22" when both lie
/// in one day (item 623, R-B-24: a System log younger than a day read "from 2026-11-22 to 2026-11-22").
pub fn days_text(from: Timestamp, to: Timestamp) -> String {
    let (first, last) = (Date::of(from), Date::of(to));
    if one_day(from, to) {
        format!("on {last}")
    } else {
        format!("from {first} to {last}")
    }
}

/// Whether `from` and `to` lie in one day: what happened between them needs no date beside [`days_text`]'s.
pub fn one_day(from: Timestamp, to: Timestamp) -> bool {
    Date::of(from) == Date::of(to)
}

/// A timestamp as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc_text(ts: Timestamp) -> String {
    let secs = ts.micros().div_euclid(1_000_000).rem_euclid(86_400);
    let (h, rest) = (secs / 3600, secs % 3600);
    format!("{}T{h:02}:{:02}:{:02}Z", Date::of(ts), rest / 60, rest % 60)
}

/// A timestamp as `YYYY-MM-DD HH:MM UTC`.
pub fn utc_minute_text(ts: Timestamp) -> String {
    let secs = ts.micros().div_euclid(1_000_000).rem_euclid(86_400);
    format!(
        "{} {:02}:{:02} UTC",
        Date::of(ts),
        secs / 3600,
        secs % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_days_of_one_date_are_named_once() {
        let day = |d: i64, h: i64| Timestamp::from_secs((d * 24 + h) * 3600);
        assert_eq!(days_text(day(20_730, 1), day(20_730, 23)), "on 2026-10-04");
        assert_eq!(
            days_text(day(20_730, 23), day(20_731, 0)),
            "from 2026-10-04 to 2026-10-05"
        );
    }

    #[test]
    fn days_round_trip_known_dates() {
        for (y, m, d, days) in [
            (1970, 1, 1, 0),
            (2000, 3, 1, 11_017),
            (2024, 12, 17, 20_074),
            (2026, 10, 4, 20_730),
            (1969, 12, 31, -1),
        ] {
            let date = Date::new(y, m, d).expect("valid");
            assert_eq!(date.days(), days, "{date}");
            assert_eq!(Date::from_days(days), date);
        }
    }

    #[test]
    fn every_day_over_four_centuries_round_trips() {
        let start = Date::new(1900, 1, 1).expect("valid").days();
        for n in start..start + 146_097 {
            assert_eq!(Date::from_days(n).days(), n);
        }
    }

    #[test]
    fn parse_accepts_iso_smbios_and_compact_forms_only() {
        let want = Date::new(2025, 2, 14);
        assert_eq!(Date::parse("2025-02-14"), want);
        assert_eq!(Date::parse("02/14/2025"), want);
        assert_eq!(Date::parse("20250214"), want);
        for bad in [
            "",
            "2024-13-01",
            "2023-02-29",
            "17/12/24",
            "2024-1x-01",
            "+2025-02-14",
            "2024",
        ] {
            assert_eq!(Date::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Date::parse("2024-02-29"), Date::new(2024, 2, 29));
    }

    #[test]
    fn dates_of_timestamps_and_text() {
        let ts = Timestamp::from_secs(1_791_115_200 + 3_723);
        assert_eq!(Date::of(ts).to_string(), "2026-10-04");
        assert_eq!(utc_text(ts), "2026-10-04T13:02:03Z");
        assert_eq!(
            Date::of(Timestamp::from_micros(-1)).to_string(),
            "1969-12-31"
        );
        let d = Date::of(ts);
        assert_eq!(d.add_days(14).to_string(), "2026-10-18");
        assert_eq!(d.days_since(Date::new(2024, 12, 17).expect("valid")), 656);
        assert_eq!(Date::of(d.start()), d);
        assert_eq!(Date::from_days(i64::MAX).year(), 9999);
    }
}
