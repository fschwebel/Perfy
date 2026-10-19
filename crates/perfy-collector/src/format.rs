//! Text output: UTC times, values in SI units with their symbol, sample flags, plain tables and sparklines.
//!
//! Numbers use the invariant format (decimal point, no grouping) whatever the user's locale. Memory is
//! shown in GiB or MiB, storage sizes in GB or MB, rates in MB/s or kB/s, ratios as percentages.

use perfy_model::frame::SampleFlags;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;

const US_PER_S: i64 = 1_000_000;
const S_PER_DAY: i64 = 86_400;

/// The current UTC time from the system clock.
pub fn utc_now() -> Timestamp {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Timestamp::from_micros(i64::try_from(since.as_micros()).unwrap_or(i64::MAX))
}

/// (year, month, day) of a day count since 1970-01-01 (proleptic Gregorian calendar).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Days since 1970-01-01 of a calendar date (no range check).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DDTHH:MM:SSZ`, with milliseconds or microseconds when the time is not a whole second.
pub fn utc(ts: Timestamp) -> String {
    let us = ts.micros();
    let secs = us.div_euclid(US_PER_S);
    let frac = us.rem_euclid(US_PER_S);
    let (y, m, d) = civil_from_days(secs.div_euclid(S_PER_DAY));
    let sod = secs.rem_euclid(S_PER_DAY);
    let base = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        sod / 3600,
        sod / 60 % 60,
        sod % 60
    );
    if frac == 0 {
        format!("{base}Z")
    } else if frac % 1000 == 0 {
        format!("{base}.{:03}Z", frac / 1000)
    } else {
        format!("{base}.{frac:06}Z")
    }
}

/// Parses `YYYY-MM-DDTHH:MM:SSZ` (years 1970 to 9999).
pub fn parse_utc(text: &str) -> Option<Timestamp> {
    let b = text.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let field = |from: usize, to: usize| -> Option<i64> {
        let part = text.get(from..to)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let (y, mo, d) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (h, mi, s) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    if y < 1970 || !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59
    {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    if civil_from_days(days) != (y, mo, d) {
        return None; // 31 April, 29 February of a common year
    }
    Some(Timestamp::from_secs(
        days * S_PER_DAY + h * 3600 + mi * 60 + s,
    ))
}

/// A duration in the largest whole unit: `2 h`, `20 min`, `5 s`, or seconds with decimals.
pub fn span(us: i64) -> String {
    const MIN: i64 = 60 * US_PER_S;
    const HOUR: i64 = 60 * MIN;
    if us != 0 && us % HOUR == 0 {
        format!("{} h", us / HOUR)
    } else if us != 0 && us % MIN == 0 {
        format!("{} min", us / MIN)
    } else if us % US_PER_S == 0 {
        format!("{} s", us / US_PER_S)
    } else {
        format!("{} s", trim_zeros(&format!("{:.6}", us as f64 / 1e6)))
    }
}

/// `hh:mm:ss` (hours not bounded to a day).
pub fn clock(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The UTC date of a time, `YYYY-MM-DD`.
pub fn utc_date(ts: Timestamp) -> String {
    utc(ts).chars().take(10).collect()
}

fn trim_zeros(text: &str) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text.to_owned()
    }
}

/// Decimals needed to show multiples of `step` exactly (at most 3).
fn decimals(step: f64) -> usize {
    (0..=3)
        .find(|d| {
            let x = step * 10f64.powi(*d as i32);
            x.round() >= 1.0 && (x - x.round()).abs() < 1e-6 * x.max(1.0)
        })
        .unwrap_or(3)
}

/// `value` with `decimals` digits; a value that rounds to zero is printed without a minus sign.
fn fixed(value: f64, decimals: usize) -> String {
    let scale = 10f64.powi(decimals as i32);
    let value = if (value * scale).round() == 0.0 {
        0.0
    } else {
        value
    };
    format!("{value:.decimals$}")
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

/// Storage sizes (decimal GB and MB) rather than memory sizes (binary GiB and MiB).
fn is_storage(metric: &str) -> bool {
    metric.starts_with("disk.") || metric.starts_with("storage.")
}

/// A value in SI units with its symbol; `lsb` (the series resolution) sets the decimals.
pub fn value(unit: Unit, metric: &str, lsb: f64, v: f64) -> String {
    if !v.is_finite() {
        return "-".to_owned();
    }
    let scaled = |scale: f64, symbol: &str| {
        let text = fixed(v / scale, decimals(lsb / scale));
        if symbol.is_empty() {
            text
        } else {
            format!("{text} {symbol}")
        }
    };
    match unit {
        Unit::Ratio => scaled(0.01, "%"),
        Unit::Byte if is_storage(metric) => {
            if v.abs() >= 1e9 {
                format!("{} GB", fixed(v / 1e9, 2))
            } else {
                format!("{} MB", fixed(v / 1e6, 1))
            }
        }
        Unit::Byte => {
            if v.abs() >= GIB {
                format!("{} GiB", fixed(v / GIB, 2))
            } else {
                format!("{} MiB", fixed(v / MIB, 1))
            }
        }
        // Network rates in bit/s with SI prefixes (conventions 7.1).
        Unit::BytePerSecond if metric.starts_with("net.") => {
            let bits = v * 8.0;
            if bits.abs() >= 1e9 {
                format!("{} Gbit/s", fixed(bits / 1e9, 2))
            } else if bits.abs() >= 1e6 {
                format!("{} Mbit/s", fixed(bits / 1e6, 1))
            } else {
                format!("{} kbit/s", fixed(bits / 1e3, 1))
            }
        }
        Unit::BytePerSecond => {
            if v.abs() >= 1e6 {
                format!("{} MB/s", fixed(v / 1e6, 2))
            } else {
                format!("{} kB/s", fixed(v / 1e3, 1))
            }
        }
        Unit::Hertz if v.abs() >= 1e6 => scaled(1e6, "MHz"),
        Unit::Count => scaled(1.0, ""),
        Unit::PerSecond => scaled(1.0, "/s"),
        other => scaled(1.0, other.symbol()),
    }
}

/// The resolution of a series in display form: its LSB with the unit symbol.
pub fn resolution(unit: Unit, lsb: f64) -> String {
    let number = trim_zeros(&format!("{lsb:.6}"));
    match unit {
        Unit::Ratio => format!("{} %", trim_zeros(&format!("{:.6}", lsb * 100.0))),
        Unit::Count => number,
        Unit::PerSecond => format!("{number} /s"),
        other => format!("{number} {}", other.symbol()),
    }
}

/// Names of the set flags, comma-separated (empty for none).
pub fn flags(f: SampleFlags) -> String {
    [
        (SampleFlags::RESET, "reset"),
        (SampleFlags::CLAMPED, "clamped"),
        (SampleFlags::STALE, "stale"),
        (SampleFlags::LATE, "late"),
        (SampleFlags::ESTIMATED, "estimated"),
        (SampleFlags::SOURCE_ERROR, "source-error"),
        (SampleFlags::IMPLAUSIBLE, "implausible"),
    ]
    .iter()
    .filter(|(flag, _)| f.contains(*flag))
    .map(|(_, name)| *name)
    .collect::<Vec<_>>()
    .join(",")
}

/// A sparkline of eight levels; `None` is a blank.
pub fn sparkline(values: &[Option<f64>]) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let finite = values.iter().flatten().filter(|v| v.is_finite());
    let (lo, hi) = finite.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
        (lo.min(*v), hi.max(*v))
    });
    values
        .iter()
        .map(|v| match v {
            Some(v) if v.is_finite() => {
                if hi > lo {
                    let level = ((v - lo) / (hi - lo) * 7.0).round() as usize;
                    LEVELS[level.min(7)]
                } else {
                    LEVELS[3]
                }
            }
            _ => ' ',
        })
        .collect()
}

/// A plain text table: columns separated by two spaces, numbers right-aligned.
pub struct Table {
    headers: Vec<&'static str>,
    right: Vec<bool>,
    rows: Vec<Vec<String>>,
}

impl Table {
    /// `columns`: header and whether the column is right-aligned.
    pub fn new(columns: &[(&'static str, bool)]) -> Table {
        Table {
            headers: columns.iter().map(|c| c.0).collect(),
            right: columns.iter().map(|c| c.1).collect(),
            rows: Vec::new(),
        }
    }

    pub fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    pub fn render(&self) -> String {
        let width = |i: usize| {
            self.rows
                .iter()
                .filter_map(|r| r.get(i))
                .map(|c| c.chars().count())
                .chain(std::iter::once(self.headers[i].chars().count()))
                .max()
                .unwrap_or(0)
        };
        let widths: Vec<usize> = (0..self.headers.len()).map(width).collect();
        let line = |cells: Vec<&str>| {
            let mut out = String::new();
            for (i, cell) in cells.iter().enumerate() {
                if i > 0 {
                    out.push_str("  ");
                }
                let pad = widths[i].saturating_sub(cell.chars().count());
                if self.right[i] {
                    out.push_str(&" ".repeat(pad));
                    out.push_str(cell);
                } else {
                    out.push_str(cell);
                    out.push_str(&" ".repeat(pad));
                }
            }
            out.trim_end().to_owned() + "\n"
        };
        let mut out = line(self.headers.clone());
        for row in &self.rows {
            out.push_str(&line(row.iter().map(String::as_str).collect()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    #[test]
    fn utc_times_round_trip_and_known_dates() {
        assert_eq!(utc(Timestamp::from_secs(0)), "1970-01-01T00:00:00Z");
        let t = parse_utc("2026-10-04T12:34:56Z").expect("parse");
        assert_eq!(t.micros(), 1_791_117_296_000_000);
        assert_eq!(utc(t), "2026-10-04T12:34:56Z");
        assert_eq!(
            utc(Timestamp::from_micros(t.micros() + 500_000)),
            "2026-10-04T12:34:56.500Z"
        );
        assert_eq!(
            utc(Timestamp::from_micros(t.micros() + 7)),
            "2026-10-04T12:34:56.000007Z"
        );
        assert_eq!(
            parse_utc("2024-02-29T00:00:00Z").map(utc).as_deref(),
            Some("2024-02-29T00:00:00Z")
        );
        check("format-utc-round-trip", 2000, |rng, case| {
            let secs = rng.range_i64(0, 253_402_300_799); // up to 9999-12-31T23:59:59Z
            let text = utc(Timestamp::from_secs(secs));
            match parse_utc(&text) {
                Some(t) if t.micros() == secs * US_PER_S => Ok(()),
                other => Err(format!("case {case}: {secs} -> {text} -> {other:?}")),
            }
        });
    }

    #[test]
    fn invalid_utc_texts_are_refused() {
        for text in [
            "",
            "2026-10-04 12:00:00Z",
            "2026-10-04T12:00:00",
            "2026-10-04T12:00:00+02:00",
            "2026-13-01T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "2026-10-04T24:00:00Z",
            "1969-12-31T23:59:59Z",
            "2026-1x-04T12:00:00Z",
            "+026-10-04T12:00:00Z",
        ] {
            assert_eq!(parse_utc(text), None, "{text}");
        }
    }

    #[test]
    fn values_use_si_units_and_the_invariant_format() {
        let cases = [
            (Unit::Ratio, "cpu.busy", 0.001, 0.4567, "45.7 %"),
            (Unit::Ratio, "cpu.busy", 0.0001, 1.0, "100.00 %"),
            (Unit::Celsius, "cpu.temperature", 0.1, 42.04, "42.0 °C"),
            (Unit::Celsius, "cpu.temperature", 0.1, -0.04, "0.0 °C"),
            (Unit::Watt, "cpu.power", 0.01, 65.257, "65.26 W"),
            (Unit::Byte, "mem.used", MIB, 17.5 * GIB, "17.50 GiB"),
            (Unit::Byte, "mem.used", MIB, 300.0 * MIB, "300.0 MiB"),
            (Unit::Byte, "disk.free", 1e6, 1.5e12, "1500.00 GB"),
            (Unit::Byte, "disk.free", 1e6, 2.5e8, "250.0 MB"),
            (Unit::BytePerSecond, "disk.read", 1.0, 3.25e6, "3.25 MB/s"),
            (Unit::BytePerSecond, "net.rx", 1.0, 1500.0, "12.0 kbit/s"),
            (Unit::BytePerSecond, "net.tx", 1.0, 2.5e6, "20.0 Mbit/s"),
            (
                Unit::BytePerSecond,
                "net.link.rx",
                125.0,
                180e6,
                "1.44 Gbit/s",
            ),
            (Unit::Hertz, "cpu.clock", 1e6, 4.25e9, "4250 MHz"),
            (Unit::Count, "proc.threads", 1.0, 1234.0, "1234"),
            (Unit::PerSecond, "mem.faults", 1.0, 12.0, "12 /s"),
            (
                Unit::RevolutionsPerMinute,
                "fan.speed",
                1.0,
                1200.0,
                "1200 rpm",
            ),
            (Unit::Volt, "cpu.vcore", 0.001, 1.1, "1.100 V"),
            (Unit::Celsius, "x", 0.1, f64::NAN, "-"),
        ];
        for (unit, metric, lsb, v, expected) in cases {
            assert_eq!(value(unit, metric, lsb, v), expected, "{metric} {v}");
        }
    }

    #[test]
    fn resolutions_flags_spans_and_clocks() {
        assert_eq!(resolution(Unit::Ratio, 0.001), "0.1 %");
        assert_eq!(resolution(Unit::Celsius, 0.1), "0.1 °C");
        assert_eq!(resolution(Unit::Byte, 1_048_576.0), "1048576 B");
        assert_eq!(flags(SampleFlags::NONE), "");
        assert_eq!(
            flags(SampleFlags::STALE.with(SampleFlags::SOURCE_ERROR)),
            "stale,source-error"
        );
        assert_eq!(
            flags(SampleFlags::LATE.with(SampleFlags::IMPLAUSIBLE)),
            "late,implausible"
        );
        assert_eq!(span(20 * US_PER_S), "20 s");
        assert_eq!(span(60 * US_PER_S), "1 min");
        assert_eq!(span(7200 * US_PER_S), "2 h");
        assert_eq!(span(1_500_000), "1.5 s");
        assert_eq!(clock(3725), "01:02:05");
        assert_eq!(clock(100 * 3600), "100:00:00");
        assert_eq!(
            utc_date(parse_utc("2026-10-04T23:59:59Z").expect("time")),
            "2026-10-04"
        );
    }

    #[test]
    fn sparklines_scale_to_the_range() {
        assert_eq!(sparkline(&[Some(0.0), Some(7.0), None, Some(3.5)]), "▁█ ▅");
        assert_eq!(sparkline(&[Some(2.0), Some(2.0)]), "▄▄");
        assert_eq!(sparkline(&[None]), " ");
    }

    #[test]
    fn tables_align_columns() {
        let mut t = Table::new(&[("name", false), ("value", true)]);
        t.row(vec!["a".to_owned(), "1.0 °C".to_owned()]);
        t.row(vec!["long name".to_owned(), "10".to_owned()]);
        assert_eq!(
            t.render(),
            "name        value\na          1.0 °C\nlong name      10\n"
        );
    }
}
