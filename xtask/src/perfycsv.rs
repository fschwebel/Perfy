//! Reading the CSV that `perfy export` writes (M10.2): `utc,metric,entity,source,unit,value,text`, one row per
//! sample, UTC seconds, `.` as the decimal separator, RFC 4180 quoting and the OWASP `'` prefix on text cells that
//! start with `=`, `+`, `-`, `@`, TAB, CR or LF. Shared by `compare-hwinfo` and `calibrate` (M10), with the UTC and
//! calendar helpers both need. Standard library only.

/// The header `perfy export` writes.
pub const HEADER: &str = "utc,metric,entity,source,unit,value,text";

/// One sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// UTC, seconds since 1970-01-01.
    pub t: i64,
    pub metric: String,
    pub entity: String,
    pub source: String,
    pub unit: String,
    pub value: f64,
    pub text: String,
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

/// The date of a day number (inverse of [`days_from_civil`]).
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

/// Days in a month of a year.
pub fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` to seconds since 1970.
pub fn parse_utc(text: &str) -> Option<i64> {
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
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = text.get(r)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    let (y, mo, d, h, mi, s) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
        num(17..19)?,
    );
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// Seconds since 1970 as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc_text(t: i64) -> String {
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// Splits one CSV line into fields: `delimiter` separates them, `"` quotes them, `""` is a quote inside quotes.
pub fn split_fields(line: &str, delimiter: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == delimiter && !quoted => fields.push(std::mem::take(&mut field)),
            c => field.push(c),
        }
    }
    fields.push(field);
    fields
}

/// A text cell as written, without the OWASP `'` prefix.
fn unprefix(cell: String) -> String {
    match cell.strip_prefix('\'') {
        Some(rest) if rest.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']) => rest.to_owned(),
        _ => cell,
    }
}

/// Parses the whole export; the first line must be [`HEADER`]. An error names the line.
pub fn parse(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .unwrap_or_default()
        .trim_start_matches('\u{feff}');
    if header != HEADER {
        return Err(format!(
            "not a perfy export: the first line is {header:?}, not {HEADER:?}"
        ));
    }
    let mut rows = Vec::new();
    for (i, line) in lines.enumerate() {
        if line.is_empty() {
            continue;
        }
        let f = split_fields(line, ',');
        let [utc, metric, entity, source, unit, value, text] = <[String; 7]>::try_from(f)
            .map_err(|f| format!("line {}: {} fields, not 7", i + 2, f.len()))?;
        let t = parse_utc(&utc).ok_or_else(|| format!("line {}: bad time {utc:?}", i + 2))?;
        let value: f64 = value
            .parse()
            .map_err(|_| format!("line {}: bad value {value:?}", i + 2))?;
        rows.push(Row {
            t,
            metric: unprefix(metric),
            entity: unprefix(entity),
            source: unprefix(source),
            unit: unprefix(unit),
            value,
            text: unprefix(text),
        });
    }
    Ok(rows)
}

/// Reads and parses an export file.
pub fn read(path: &std::path::Path) -> Result<Vec<Row>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The value at quantile `q` (0-1) of `values` (linear interpolation between order statistics); `None` when empty.
pub fn quantile(values: &[f64], q: f64) -> Option<f64> {
    let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let pos = q.clamp(0.0, 1.0) * (v.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    Some(v[lo] + (v[hi] - v[lo]) * (pos - lo as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_texts_round_trip_and_bad_ones_are_refused() {
        for t in [0, 951_782_400, 1_791_230_400, 4_102_444_799] {
            assert_eq!(parse_utc(&utc_text(t)), Some(t), "{t}");
        }
        assert_eq!(parse_utc("2026-10-05T20:00:00Z"), Some(1_791_230_400));
        assert_eq!(parse_utc("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        for bad in [
            "2026-10-05 20:00:00Z",
            "2026-10-05T20:00:00",
            "2025-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-10-05T24:00:00Z",
            "2026-1-05T20:00:00Z",
        ] {
            assert_eq!(parse_utc(bad), None, "{bad}");
        }
    }

    #[test]
    fn an_export_parses_with_quotes_and_the_formula_prefix() {
        let csv = "utc,metric,entity,source,unit,value,text\n\
                   2026-10-05T20:00:00Z,cpu.tctl,cpu/pkg0,rmsdk,\u{b0}C,85.125,\n\
                   2026-10-05T20:00:01Z,disk.busy,\"disk/A, B\",pdh,1,0.5,\n\
                   2026-10-05T20:00:01Z,disk.busy,'-dash model,pdh,1,1e-3,\n\
                   2026-10-05T20:00:02Z,label.tags,sys,analytics,count,129,ppt_limit+thread_pool\n";
        let rows = parse(csv).expect("parses");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].value, 85.125);
        assert_eq!(rows[0].unit, "\u{b0}C");
        assert_eq!(rows[1].entity, "disk/A, B");
        assert_eq!(rows[2].entity, "-dash model");
        assert_eq!(rows[2].value, 0.001);
        assert_eq!(rows[3].text, "ppt_limit+thread_pool");
        assert_eq!(rows[3].t - rows[0].t, 2);
        assert!(parse("a,b\n").is_err());
        assert!(parse(&format!("{HEADER}\n2026-10-05T20:00:00Z,x,y,z,1,abc,\n")).is_err());
        assert!(parse(&format!("{HEADER}\n2026-10-05T20:00:00Z,x,y\n")).is_err());
    }

    #[test]
    fn quantiles_interpolate_and_ignore_non_finite_values() {
        let v = [4.0, 1.0, 3.0, 2.0, f64::NAN];
        assert_eq!(quantile(&v, 0.0), Some(1.0));
        assert_eq!(quantile(&v, 0.5), Some(2.5));
        assert_eq!(quantile(&v, 1.0), Some(4.0));
        assert_eq!(quantile(&[], 0.5), None);
    }
}
