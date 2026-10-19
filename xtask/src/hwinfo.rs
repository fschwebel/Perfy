//! `cargo xtask compare-hwinfo` (M10.4, V7, docs/dev/testing.md section 15): compares Perfy's series, from a
//! `perfy export` CSV, with an HWiNFO sensor log (CSV logging) over the same window, pair by pair as the committed
//! table `hwinfo_map.txt` says, and reports the differences against each pair's tolerance.
//!
//! - HWiNFO log: the header names each column with its unit (`CPU (Tctl/Tdie) [°C]`); names may repeat (one per
//!   DIMM). The file is UTF-8 or the ANSI code page (Windows-1252); the field separator is `,` or `;` (detected
//!   from the header); numbers take `.` or `,` as the decimal separator, with or without grouping. Rows whose first
//!   field is not a date (the header repeated at the end, the sensor-name row) are skipped. Times are local:
//!   `--tz europe` (default: CET/CEST with the EU rules, this machine's zone), `utc` or a fixed `+hh:mm`; in the
//!   repeated hour of the autumn change the earlier offset is used until the times go back. Dates are
//!   day-month-year unless `--date-order` says otherwise (`auto` reads year-first dates too).
//! - Perfy: the export's UTC rows ([`crate::perfycsv`]).
//! - Comparison: in buckets of `--bucket` seconds (default 60) over `[--from, --to)` (default: the overlap of the
//!   two files), the median of each side, with at least 3 samples per side. A bucket is steady when the Perfy
//!   samples' 10-90 % range is at most twice the tolerance; only steady buckets decide. A pair passes when it has
//!   a steady bucket and every steady bucket is within its tolerance; `ratio` pairs report the median ratio only;
//!   a pair without its column, its series or a comparable bucket is reported as missing.
//! - Output: a Markdown report on standard output (or `--out <file>`, never replacing a file); exit code 0 when
//!   no pair fails, 1 when one does, 2 on a usage or input error. `--list-columns` prints the log's columns.

use crate::perfycsv::{
    self, Row, days_from_civil, days_in_month, quantile, split_fields, utc_text,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The committed pair table.
pub const MAP: &str = include_str!("hwinfo_map.txt");

pub const USAGE: &str = "\
usage: cargo xtask compare-hwinfo <hwinfo.csv> --perfy <perfy-export.csv> [--from <utc>] [--to <utc>]
           [--tz europe|utc|+hh:mm] [--date-order auto|dmy|mdy|ymd] [--bucket <seconds>] [--map <table>]
           [--out <report.md>]
       cargo xtask compare-hwinfo <hwinfo.csv> --list-columns [--date-order ...] [--tz ...]";

/// How local HWiNFO times become UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Utc,
    /// A fixed offset east of UTC, seconds.
    Fixed(i64),
    /// CET (UTC+1) with the EU summer time: UTC+2 from the last Sunday of March 01:00 UTC to the last Sunday of
    /// October 01:00 UTC.
    Europe,
}

impl Zone {
    pub fn parse(text: &str) -> Option<Zone> {
        match text {
            "utc" | "UTC" => Some(Zone::Utc),
            "europe" => Some(Zone::Europe),
            _ => {
                let (sign, rest) = match text.as_bytes().first()? {
                    b'+' => (1, &text[1..]),
                    b'-' => (-1, &text[1..]),
                    _ => return None,
                };
                let (h, m) = rest.split_once(':')?;
                let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
                (h <= 14 && m < 60 && rest.len() == 5)
                    .then_some(Zone::Fixed(sign * (h * 3600 + m * 60)))
            }
        }
    }

    pub fn describe(self) -> String {
        match self {
            Zone::Utc => "UTC".to_owned(),
            Zone::Fixed(s) => format!(
                "fixed UTC{}{:02}:{:02}",
                if s < 0 { '-' } else { '+' },
                s.abs() / 3600,
                s.abs() / 60 % 60
            ),
            Zone::Europe => "CET/CEST (EU rules)".to_owned(),
        }
    }
}

/// UTC seconds of the last Sunday of `month` at 01:00 UTC.
fn last_sunday_0100(year: i64, month: i64) -> i64 {
    let last = days_from_civil(year, month, days_in_month(year, month));
    // 1970-01-01 was a Thursday: (days + 4) mod 7 is the weekday, 0 = Sunday.
    let back = (last + 4).rem_euclid(7);
    (last - back) * 86_400 + 3600
}

/// The UTC offset in effect at a UTC instant, seconds.
fn offset_at(zone: Zone, utc: i64) -> i64 {
    match zone {
        Zone::Utc => 0,
        Zone::Fixed(s) => s,
        Zone::Europe => {
            let (year, _, _) = perfycsv::civil_from_days(utc.div_euclid(86_400));
            if (last_sunday_0100(year, 3)..last_sunday_0100(year, 10)).contains(&utc) {
                7200
            } else {
                3600
            }
        }
    }
}

/// The UTC instant of a local time. A local time that exists twice (the repeated hour) takes the earlier instant
/// unless it would go back before `previous`; one that does not exist (the skipped hour) takes the later offset.
pub fn local_to_utc(zone: Zone, local: i64, previous: Option<i64>) -> i64 {
    let candidates: Vec<i64> = [7200, 3600, 0]
        .into_iter()
        .chain(match zone {
            Zone::Fixed(s) => Some(s),
            _ => None,
        })
        .map(|o| local - o)
        .filter(|&u| offset_at(zone, u) == local - u)
        .collect();
    let mut sorted = candidates;
    sorted.sort_unstable();
    sorted.dedup();
    match sorted.as_slice() {
        [] => local - offset_at(zone, local - 3600),
        [one] => *one,
        [first, .., last] => match previous {
            Some(p) if *first < p - 1800 => *last,
            _ => *first,
        },
    }
}

/// Day order of the HWiNFO date column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOrder {
    Auto,
    Dmy,
    Mdy,
    Ymd,
}

fn parse_date(text: &str, order: DateOrder) -> Option<(i64, i64, i64)> {
    let parts: Vec<&str> = text.trim().split(['.', '/', '-']).collect();
    let [a, b, c] = parts.as_slice() else {
        return None;
    };
    let n = |s: &str| -> Option<i64> {
        (!s.is_empty() && s.len() <= 4 && s.bytes().all(|x| x.is_ascii_digit()))
            .then(|| s.parse().ok())?
    };
    let (a, b, c) = (n(a)?, n(b)?, n(c)?);
    let (y, m, d) = match order {
        DateOrder::Ymd => (a, b, c),
        DateOrder::Mdy => (c, a, b),
        DateOrder::Dmy => (c, b, a),
        DateOrder::Auto if a > 31 => (a, b, c),
        DateOrder::Auto => (c, b, a),
    };
    let y = if y < 100 { y + 2000 } else { y };
    ((1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)).then_some((y, m, d))
}

/// `HH:MM:SS` with an optional fraction, as whole seconds of the day.
fn parse_time(text: &str) -> Option<i64> {
    let main = text.trim().split(['.', ',']).next()?;
    let p: Vec<i64> = main
        .split(':')
        .map(|s| s.parse().ok())
        .collect::<Option<Vec<i64>>>()?;
    let [h, m, s] = p.as_slice() else {
        return None;
    };
    (*h < 24 && *m < 60 && *s < 61).then_some(h * 3600 + m * 60 + s.min(&59))
}

/// A number in either notation: `.` or `,` as the decimal separator, spaces or the other separator as grouping;
/// `Yes`/`No` as 1/0. `None` for anything else.
pub fn parse_number(text: &str) -> Option<f64> {
    let t: String = text
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\u{a0}' | '\u{202f}' | '\''))
        .collect();
    match t.as_str() {
        "" => return None,
        "Yes" | "yes" => return Some(1.0),
        "No" | "no" => return Some(0.0),
        _ => {}
    }
    let (last_dot, last_comma) = (t.rfind('.'), t.rfind(','));
    let normal = match (last_dot, last_comma) {
        (Some(d), Some(c)) if c > d => t.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => t.replace(',', ""),
        (None, Some(_)) if t.matches(',').count() == 1 => t.replace(',', "."),
        (None, Some(_)) => t.replace(',', ""),
        _ => t,
    };
    normal.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Text of the log: UTF-8 (with or without a byte-order mark), else Windows-1252.
pub fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    // Windows-1252 differs from Latin-1 in 0x80-0x9F; HWiNFO logs use few of them.
    const HIGH: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9f => HIGH[usize::from(b - 0x80)],
            _ => char::from(b),
        })
        .collect()
}

/// A parsed HWiNFO log.
#[derive(Debug, Clone, PartialEq)]
pub struct HwLog {
    /// Column names after Date and Time, in order (names may repeat).
    pub columns: Vec<String>,
    /// UTC second and the values of each row.
    pub rows: Vec<(i64, Vec<Option<f64>>)>,
    pub delimiter: char,
    /// Rows skipped (no date: the trailing header and sensor-name rows).
    pub skipped: usize,
}

/// The field separator of the header: `;` when it has more of them than commas outside quotes.
fn delimiter_of(header: &str) -> char {
    let (mut quoted, mut commas, mut semicolons) = (false, 0, 0);
    for c in header.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => commas += 1,
            ';' if !quoted => semicolons += 1,
            _ => {}
        }
    }
    if semicolons > commas { ';' } else { ',' }
}

/// Parses a log; the first two columns must be the date and the time.
pub fn parse_log(text: &str, order: DateOrder, zone: Zone) -> Result<HwLog, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = lines.next().ok_or("the HWiNFO log is empty")?;
    let delimiter = delimiter_of(header);
    let names = split_fields(header, delimiter);
    if names.len() < 3
        || !names[0].trim().eq_ignore_ascii_case("date")
        || !names[1].trim().eq_ignore_ascii_case("time")
    {
        return Err(format!(
            "not an HWiNFO sensor log: the header starts with {:?}, not Date and Time",
            names.iter().take(2).collect::<Vec<_>>()
        ));
    }
    let columns: Vec<String> = names[2..].iter().map(|n| n.trim().to_owned()).collect();
    let mut rows = Vec::new();
    let mut skipped = 0;
    let mut previous = None;
    for line in lines {
        let f = split_fields(line, delimiter);
        let (Some(date), Some(time)) = (f.first(), f.get(1)) else {
            skipped += 1;
            continue;
        };
        let (Some((y, m, d)), Some(sod)) = (parse_date(date, order), parse_time(time)) else {
            skipped += 1;
            continue;
        };
        let local = days_from_civil(y, m, d) * 86_400 + sod;
        let utc = local_to_utc(zone, local, previous);
        previous = Some(utc);
        let values = (0..columns.len())
            .map(|i| f.get(i + 2).and_then(|v| parse_number(v)))
            .collect();
        rows.push((utc, values));
    }
    if rows.is_empty() {
        return Err("the HWiNFO log has no dated row".to_owned());
    }
    Ok(HwLog {
        columns,
        rows,
        delimiter,
        skipped,
    })
}

/// A pair's check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Check {
    Abs(f64),
    Rel(f64),
    Ratio,
}

/// One row of the pair table.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    pub name: String,
    pub metric: String,
    pub entity: String,
    pub source: Option<String>,
    /// Column names and the occurrence (1-based) of each alternative.
    pub columns: Vec<(String, usize)>,
    pub check: Check,
}

/// Parses a pair table (see `hwinfo_map.txt`).
pub fn parse_map(text: &str) -> Result<Vec<Pair>, String> {
    let mut pairs = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('|').map(str::trim).collect();
        let [name, metric, entity, source, columns, check] = f.as_slice() else {
            return Err(format!("map line {}: {} fields, not 6", i + 1, f.len()));
        };
        let columns = columns
            .split(';')
            .map(|c| {
                let c = c.trim();
                match c.rsplit_once('@') {
                    Some((n, k)) if !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) => {
                        (n.trim().to_owned(), k.parse().unwrap_or(1).max(1))
                    }
                    _ => (c.to_owned(), 1),
                }
            })
            .collect();
        let check = match check.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["ratio"] => Check::Ratio,
            ["abs", x] => Check::Abs(
                x.parse()
                    .map_err(|_| format!("map line {}: bad tolerance", i + 1))?,
            ),
            ["rel", x] => Check::Rel(
                x.parse()
                    .map_err(|_| format!("map line {}: bad tolerance", i + 1))?,
            ),
            _ => {
                return Err(format!(
                    "map line {}: check must be abs <x>, rel <x> or ratio",
                    i + 1
                ));
            }
        };
        pairs.push(Pair {
            name: (*name).to_owned(),
            metric: (*metric).to_owned(),
            entity: (*entity).to_owned(),
            source: (*source != "-").then(|| (*source).to_owned()),
            columns,
            check,
        });
    }
    Ok(pairs)
}

fn normalize(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The index of the first alternative present in `columns`, with its name.
pub fn find_column(columns: &[String], wanted: &[(String, usize)]) -> Option<(usize, String)> {
    wanted.iter().find_map(|(name, occurrence)| {
        let n = normalize(name);
        columns
            .iter()
            .enumerate()
            .filter(|(_, c)| normalize(c) == n)
            .nth(occurrence - 1)
            .map(|(i, c)| {
                (
                    i,
                    if *occurrence > 1 {
                        format!("{c} @{occurrence}")
                    } else {
                        c.clone()
                    },
                )
            })
    })
}

/// One compared bucket.
#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    pub start: i64,
    pub hwinfo: f64,
    pub perfy: f64,
    /// Perfy - HWiNFO in the unit (`abs`), percent of HWiNFO (`rel`), or the ratio Perfy / HWiNFO.
    pub diff: f64,
    pub steady: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Pass,
    Fail,
    Info,
    Missing(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PairResult {
    pub pair: Pair,
    pub column: Option<String>,
    pub source: Option<String>,
    pub buckets: Vec<Bucket>,
    pub verdict: Verdict,
}

fn tolerance(check: Check) -> f64 {
    match check {
        Check::Abs(x) | Check::Rel(x) => x,
        Check::Ratio => f64::INFINITY,
    }
}

/// Compares every pair over `[from, to)` in buckets of `bucket` seconds.
pub fn compare(
    pairs: &[Pair],
    log: &HwLog,
    perfy: &[Row],
    from: i64,
    to: i64,
    bucket: i64,
) -> Vec<PairResult> {
    pairs
        .iter()
        .map(|pair| {
            let mut result = PairResult {
                pair: pair.clone(),
                column: None,
                source: None,
                buckets: Vec::new(),
                verdict: Verdict::Missing(String::new()),
            };
            let Some((index, column)) = find_column(&log.columns, &pair.columns) else {
                result.verdict = Verdict::Missing("no HWiNFO column".to_owned());
                return result;
            };
            result.column = Some(column);
            let series: Vec<&Row> = perfy
                .iter()
                .filter(|r| r.metric == pair.metric && r.entity == pair.entity)
                .filter(|r| pair.source.as_ref().is_none_or(|s| &r.source == s))
                .collect();
            let Some(source) = series.first().map(|r| r.source.clone()) else {
                result.verdict = Verdict::Missing("no Perfy series".to_owned());
                return result;
            };
            result.source = Some(source.clone());
            let mut hw: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
            for (t, values) in &log.rows {
                if (from..to).contains(t)
                    && let Some(Some(v)) = values.get(index)
                {
                    hw.entry((t - from) / bucket).or_default().push(*v);
                }
            }
            let mut pf: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
            for r in series
                .iter()
                .filter(|r| r.source == source && (from..to).contains(&r.t))
            {
                pf.entry((r.t - from) / bucket).or_default().push(r.value);
            }
            for (k, h) in &hw {
                let Some(p) = pf.get(k) else { continue };
                if h.len() < 3 || p.len() < 3 {
                    continue;
                }
                let (Some(hm), Some(pm)) = (quantile(h, 0.5), quantile(p, 0.5)) else {
                    continue;
                };
                let spread = quantile(p, 0.9).unwrap_or(pm) - quantile(p, 0.1).unwrap_or(pm);
                let (diff, steady) = match pair.check {
                    Check::Abs(x) => (pm - hm, spread <= 2.0 * x),
                    Check::Rel(x) => (
                        if hm == 0.0 {
                            if pm == 0.0 { 0.0 } else { f64::INFINITY }
                        } else {
                            (pm - hm) / hm.abs() * 100.0
                        },
                        spread <= 2.0 * x / 100.0 * pm.abs().max(hm.abs()),
                    ),
                    Check::Ratio => (if hm == 0.0 { f64::NAN } else { pm / hm }, true),
                };
                result.buckets.push(Bucket {
                    start: from + k * bucket,
                    hwinfo: hm,
                    perfy: pm,
                    diff,
                    steady,
                });
            }
            let steady: Vec<&Bucket> = result.buckets.iter().filter(|b| b.steady).collect();
            result.verdict = if result.buckets.is_empty() {
                Verdict::Missing("no bucket with 3 samples on both sides".to_owned())
            } else if pair.check == Check::Ratio {
                Verdict::Info
            } else if steady.is_empty() {
                Verdict::Missing("no steady bucket".to_owned())
            } else if steady.iter().all(|b| b.diff.abs() <= tolerance(pair.check)) {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
            result
        })
        .collect()
}

fn number(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.2}")
    } else {
        "-".to_owned()
    }
}

/// The Markdown report.
pub fn report(results: &[PairResult], header: &[String]) -> String {
    let mut out = String::from("# HWiNFO cross-check\n\n");
    for h in header {
        out.push_str(&format!("- {h}\n"));
    }
    let count = |v: &dyn Fn(&Verdict) -> bool| results.iter().filter(|r| v(&r.verdict)).count();
    out.push_str(&format!(
        "- Result: {} pass, {} fail, {} reported only, {} missing\n\n",
        count(&|v| *v == Verdict::Pass),
        count(&|v| *v == Verdict::Fail),
        count(&|v| *v == Verdict::Info),
        count(&|v| matches!(v, Verdict::Missing(_)))
    ));
    out.push_str("| Pair | HWiNFO column | Perfy series | Buckets (steady) | Median difference | Largest steady difference | Tolerance | Result |\n");
    out.push_str("|---|---|---|---|---|---|---|---|\n");
    for r in results {
        let steady: Vec<f64> = r
            .buckets
            .iter()
            .filter(|b| b.steady)
            .map(|b| b.diff)
            .collect();
        let all: Vec<f64> = r.buckets.iter().map(|b| b.diff).collect();
        let worst = steady.iter().copied().fold(None, |m: Option<f64>, d| {
            Some(m.map_or(d, |m| if d.abs() > m.abs() { d } else { m }))
        });
        let (unit, tol) = match r.pair.check {
            Check::Abs(x) => ("", format!("±{x}")),
            Check::Rel(x) => (" %", format!("±{x} %")),
            Check::Ratio => (" (ratio)", "-".to_owned()),
        };
        let verdict = match &r.verdict {
            Verdict::Pass => "pass".to_owned(),
            Verdict::Fail => "**fail**".to_owned(),
            Verdict::Info => "reported".to_owned(),
            Verdict::Missing(why) => format!("missing: {why}"),
        };
        let shown = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{}{unit}", number(v)));
        out.push_str(&format!(
            "| {} | {} | {} {} ({}) | {} ({}) | {} | {} | {tol} | {verdict} |\n",
            r.pair.name,
            r.column.as_deref().unwrap_or("-"),
            r.pair.metric,
            r.pair.entity,
            r.source
                .as_deref()
                .or(r.pair.source.as_deref())
                .unwrap_or("any"),
            r.buckets.len(),
            steady.len(),
            shown(quantile(&all, 0.5)),
            shown(worst),
        ));
    }
    out.push_str(
        "\nDifferences are Perfy minus HWiNFO, of the bucket medians: in the unit for \
         absolute checks, in percent of the HWiNFO value for relative ones. Only steady buckets (Perfy's 10-90 % \
         range within twice the tolerance) decide.\n",
    );
    out
}

struct Options {
    log: PathBuf,
    perfy: Option<PathBuf>,
    from: Option<i64>,
    to: Option<i64>,
    zone: Zone,
    order: DateOrder,
    bucket: i64,
    map: Option<PathBuf>,
    out: Option<PathBuf>,
    list: bool,
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        log: PathBuf::new(),
        perfy: None,
        from: None,
        to: None,
        zone: Zone::Europe,
        order: DateOrder::Auto,
        bucket: 60,
        map: None,
        out: None,
        list: false,
    };
    let mut log = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or(format!("{what} needs a value"));
        match a.as_str() {
            "--perfy" => o.perfy = Some(PathBuf::from(value("--perfy")?)),
            "--from" => {
                o.from = Some(
                    perfycsv::parse_utc(&value("--from")?).ok_or("--from: YYYY-MM-DDTHH:MM:SSZ")?,
                )
            }
            "--to" => {
                o.to =
                    Some(perfycsv::parse_utc(&value("--to")?).ok_or("--to: YYYY-MM-DDTHH:MM:SSZ")?)
            }
            "--tz" => o.zone = Zone::parse(&value("--tz")?).ok_or("--tz: europe, utc or +hh:mm")?,
            "--date-order" => {
                o.order = match value("--date-order")?.as_str() {
                    "auto" => DateOrder::Auto,
                    "dmy" => DateOrder::Dmy,
                    "mdy" => DateOrder::Mdy,
                    "ymd" => DateOrder::Ymd,
                    _ => return Err("--date-order: auto, dmy, mdy or ymd".to_owned()),
                }
            }
            "--bucket" => {
                o.bucket = value("--bucket")?
                    .parse()
                    .ok()
                    .filter(|b| (10..=3600).contains(b))
                    .ok_or("--bucket: 10 to 3600 seconds")?;
            }
            "--map" => o.map = Some(PathBuf::from(value("--map")?)),
            "--out" => o.out = Some(PathBuf::from(value("--out")?)),
            "--list-columns" => o.list = true,
            other if !other.starts_with("--") && log.is_none() => log = Some(PathBuf::from(other)),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    o.log = log.ok_or("the HWiNFO log is required")?;
    if !o.list && o.perfy.is_none() {
        return Err("--perfy <perfy export CSV> is required".to_owned());
    }
    Ok(o)
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Runs the comparison; the exit code (0 pass, 1 a pair failed, 2 usage or input error).
pub fn run(args: &[String]) -> u8 {
    let o = match parse_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("compare-hwinfo: {e}\n{USAGE}");
            return 2;
        }
    };
    match execute(&o) {
        Ok(failed) => u8::from(failed),
        Err(e) => {
            eprintln!("compare-hwinfo: {e}");
            2
        }
    }
}

fn execute(o: &Options) -> Result<bool, String> {
    let bytes = std::fs::read(&o.log).map_err(|e| format!("{}: {e}", o.log.display()))?;
    let log = parse_log(&decode(&bytes), o.order, o.zone)?;
    if o.list {
        for (i, c) in log.columns.iter().enumerate() {
            println!("{:4} {c}", i + 3);
        }
        return Ok(false);
    }
    let map_text = match &o.map {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        None => MAP.to_owned(),
    };
    let pairs = parse_map(&map_text)?;
    let perfy_path = o.perfy.as_ref().ok_or("--perfy is required")?;
    let perfy = perfycsv::read(perfy_path)?;
    let (log_from, log_to) = (
        log.rows.iter().map(|r| r.0).min().unwrap_or(0),
        log.rows.iter().map(|r| r.0).max().unwrap_or(0) + 1,
    );
    let (pf_from, pf_to) = (
        perfy.iter().map(|r| r.t).min().unwrap_or(0),
        perfy.iter().map(|r| r.t).max().unwrap_or(0) + 1,
    );
    let from = o.from.unwrap_or(log_from.max(pf_from));
    let to = o.to.unwrap_or(log_to.min(pf_to));
    if from >= to {
        return Err(format!(
            "the two files do not overlap: HWiNFO {} to {} UTC ({}), Perfy {} to {} UTC",
            utc_text(log_from),
            utc_text(log_to),
            o.zone.describe(),
            utc_text(pf_from),
            utc_text(pf_to)
        ));
    }
    let results = compare(&pairs, &log, &perfy, from, to, o.bucket);
    let header = vec![
        format!(
            "HWiNFO log: {}, {} rows ({} skipped), field separator `{}`, local time {}",
            file_name(&o.log),
            log.rows.len(),
            log.skipped,
            log.delimiter,
            o.zone.describe()
        ),
        format!(
            "Perfy export: {}, {} rows",
            file_name(perfy_path),
            perfy.len()
        ),
        format!(
            "Window: {} to {} UTC, buckets of {} s",
            utc_text(from),
            utc_text(to),
            o.bucket
        ),
        format!(
            "Pairs: {}",
            o.map
                .as_ref()
                .map_or("xtask/src/hwinfo_map.txt".to_owned(), |p| file_name(p))
        ),
    ];
    let text = report(&results, &header);
    match &o.out {
        Some(p) => {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)
                .map_err(|e| format!("{}: {e}", p.display()))?;
            std::io::Write::write_all(&mut f, text.as_bytes())
                .map_err(|e| format!("{}: {e}", p.display()))?;
            eprintln!("compare-hwinfo: report written to {}", p.display());
        }
        None => print!("{text}"),
    }
    Ok(results.iter().any(|r| r.verdict == Verdict::Fail))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_791_230_400; // 2026-10-05T20:00:00Z, 22:00 CEST

    #[test]
    fn eu_rules_give_summer_and_winter_offsets_and_handle_both_changes() {
        // 2026: summer time from 29 March 01:00 UTC to 25 October 01:00 UTC.
        let local =
            |y, m, d, h: i64, mi: i64| days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60;
        assert_eq!(
            local_to_utc(Zone::Europe, local(2026, 10, 5, 22, 0), None),
            T0
        );
        assert_eq!(
            local_to_utc(Zone::Europe, local(2026, 1, 15, 12, 0), None),
            local(2026, 1, 15, 11, 0)
        );
        // Spring: 02:30 local does not exist; it reads as 01:30 UTC (the later offset applied).
        assert_eq!(
            local_to_utc(Zone::Europe, local(2026, 3, 29, 2, 30), None),
            local(2026, 3, 29, 0, 30)
        );
        // Autumn: 02:30 local happens twice (00:30 and 01:30 UTC). A log going on from 02:59 CEST to 02:00 CET.
        let first = local_to_utc(Zone::Europe, local(2026, 10, 25, 2, 30), None);
        assert_eq!(first, local(2026, 10, 25, 0, 30));
        let before = local_to_utc(Zone::Europe, local(2026, 10, 25, 2, 59), Some(first));
        assert_eq!(before, local(2026, 10, 25, 0, 59));
        let after = local_to_utc(Zone::Europe, local(2026, 10, 25, 2, 0), Some(before));
        assert_eq!(after, local(2026, 10, 25, 1, 0));
        assert_eq!(local_to_utc(Zone::Utc, 100, None), 100);
        assert_eq!(
            local_to_utc(Zone::Fixed(-5 * 3600), 100, None),
            100 + 5 * 3600
        );
        assert_eq!(Zone::parse("+05:30"), Some(Zone::Fixed(19_800)));
        assert_eq!(Zone::parse("5:30"), None);
    }

    #[test]
    fn numbers_read_in_both_notations() {
        for (text, v) in [
            ("45.2", 45.2),
            ("45,2", 45.2),
            ("1,234.5", 1234.5),
            ("1.234,5", 1234.5),
            ("1 234,5", 1234.5),
            ("1\u{a0}234,5", 1234.5),
            ("-3,25", -3.25),
            ("1200", 1200.0),
            ("Yes", 1.0),
            ("No", 0.0),
        ] {
            assert_eq!(parse_number(text), Some(v), "{text}");
        }
        for bad in ["", "abc", "1.2.3x", "NaN"] {
            assert_eq!(parse_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn dates_and_times_read_in_the_usual_orders() {
        assert_eq!(
            parse_date("5.10.2026", DateOrder::Auto),
            Some((2026, 10, 5))
        );
        assert_eq!(
            parse_date("05/10/2026", DateOrder::Dmy),
            Some((2026, 10, 5))
        );
        assert_eq!(
            parse_date("10/05/2026", DateOrder::Mdy),
            Some((2026, 10, 5))
        );
        assert_eq!(
            parse_date("2026-10-05", DateOrder::Auto),
            Some((2026, 10, 5))
        );
        assert_eq!(parse_date("31.2.2026", DateOrder::Auto), None);
        assert_eq!(parse_date("Date", DateOrder::Auto), None);
        assert_eq!(parse_time("22:00:01.123"), Some(79_201));
        assert_eq!(parse_time("22:00:01,5"), Some(79_201));
        assert_eq!(parse_time("25:00:00"), None);
    }

    #[test]
    fn windows_1252_bytes_decode_and_utf8_wins_when_valid() {
        assert_eq!(decode(b"CPU [\xb0C] \x80"), "CPU [\u{b0}C] \u{20ac}");
        assert_eq!(decode("CPU [\u{b0}C]".as_bytes()), "CPU [\u{b0}C]");
        assert_eq!(decode(b"\xef\xbb\xbfDate"), "Date");
    }

    #[test]
    fn the_committed_table_parses_and_names_known_metrics() {
        let pairs = parse_map(MAP).expect("the committed table parses");
        assert!(pairs.len() >= 20, "{}", pairs.len());
        for p in &pairs {
            assert!(!p.columns.is_empty(), "{}", p.name);
            assert!(
                p.metric.contains('.')
                    && p.metric
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_'),
                "{}",
                p.metric
            );
        }
        let tctl = pairs.iter().find(|p| p.metric == "cpu.tctl").expect("Tctl");
        assert_eq!(tctl.check, Check::Abs(2.0));
        let ppt = pairs.iter().find(|p| p.metric == "cpu.ppt").expect("PPT");
        assert_eq!(ppt.check, Check::Rel(5.0));
        let rapl = pairs
            .iter()
            .find(|p| p.metric == "cpu.power.package")
            .expect("RAPL");
        assert_eq!(rapl.check, Check::Ratio);
        let dimm2 = pairs
            .iter()
            .find(|p| p.entity == "chip/spd5118-51")
            .expect("DIMM 2");
        assert_eq!(
            dimm2.columns,
            [("SPD Hub Temperature [\u{b0}C]".to_owned(), 2)]
        );
        assert!(parse_map("a | b | c\n").is_err());
        assert!(parse_map("a | b | c | - | d [W] | rel x\n").is_err());
        assert!(parse_map("a | b | c | - | d [W] | median\n").is_err());
    }

    /// A synthetic HWiNFO log of `n` seconds from 22:00:00 CEST on 5 October 2026, one row every 2 s: Tctl, CPU PPT,
    /// two `SPD Hub Temperature` columns and a GPU fan, then the trailing header and sensor-name rows HWiNFO writes.
    fn synthetic_log(comma_decimal: bool, n: i64, tctl: impl Fn(i64) -> f64) -> String {
        let sep = if comma_decimal { ';' } else { ',' };
        let num = |v: f64| {
            let s = format!("{v:.3}");
            if comma_decimal {
                s.replace('.', ",")
            } else {
                s
            }
        };
        let header = [
            "Date",
            "Time",
            "CPU (Tctl/Tdie) [\u{b0}C]",
            "CPU PPT [W]",
            "SPD Hub Temperature [\u{b0}C]",
            "SPD Hub Temperature [\u{b0}C]",
            "GPU Fan [RPM]",
        ]
        .iter()
        .map(|h| format!("\"{h}\""))
        .collect::<Vec<_>>()
        .join(&sep.to_string());
        let mut out = format!("{header}\r\n");
        for s in (0..n).step_by(2) {
            let (h, m, sec) = (22 + s / 3600, s / 60 % 60, s % 60);
            out.push_str(&format!(
                "5.10.2026{sep}{h:02}:{m:02}:{sec:02}.250{sep}{}{sep}{}{sep}{}{sep}{}{sep}{}\r\n",
                num(tctl(s)),
                num(160.0),
                num(41.0),
                num(43.5),
                if comma_decimal {
                    "1 250".to_owned()
                } else {
                    "1250".to_owned()
                },
            ));
        }
        out.push_str(&format!("{header}\r\n"));
        out.push_str(
            &format!(",,\"CPU [#0]: AMD Ryzen\"{sep}\"CPU [#0]\"\r\n")
                .replace(',', &sep.to_string()),
        );
        out
    }

    fn perfy_rows(n: i64, tctl: impl Fn(i64) -> f64) -> Vec<Row> {
        let row = |t: i64, metric: &str, entity: &str, source: &str, value: f64| Row {
            t: T0 + t,
            metric: metric.to_owned(),
            entity: entity.to_owned(),
            source: source.to_owned(),
            unit: String::new(),
            value,
            text: String::new(),
        };
        let mut rows = Vec::new();
        for t in 0..n {
            rows.push(row(t, "cpu.tctl", "cpu/pkg0", "rmsdk", tctl(t)));
            rows.push(row(t, "cpu.ppt", "cpu/pkg0", "rmsdk", 166.0));
            rows.push(row(t, "gpu.fan.speed", "gpu/1002:7550", "adlx", 1240.0));
            if t % 5 == 0 {
                rows.push(row(t, "mem.dimm.temp", "chip/spd5118-50", "pawnio", 41.25));
                rows.push(row(t, "mem.dimm.temp", "chip/spd5118-51", "pawnio", 46.0));
            }
        }
        rows
    }

    fn verdict_of<'a>(results: &'a [PairResult], name_part: &str) -> &'a PairResult {
        results
            .iter()
            .find(|r| r.pair.name.contains(name_part))
            .expect(name_part)
    }

    #[test]
    fn a_synthetic_log_in_either_notation_gives_the_same_verdicts() {
        for comma in [false, true] {
            let text = synthetic_log(comma, 300, |_| 70.0);
            let log = parse_log(&text, DateOrder::Auto, Zone::Europe).expect("the log parses");
            assert_eq!(log.delimiter, if comma { ';' } else { ',' });
            assert_eq!(log.rows.len(), 150);
            assert_eq!(log.skipped, 2, "the trailing header and sensor-name rows");
            assert_eq!(log.rows[0].0, T0, "22:00:00.250 CEST is 20:00:00 UTC");
            let pairs = parse_map(MAP).expect("map");
            let r = compare(&pairs, &log, &perfy_rows(300, |_| 71.5), T0, T0 + 300, 60);
            let tctl = verdict_of(&r, "Tctl (Ryzen");
            assert_eq!(tctl.verdict, Verdict::Pass, "1.5 degC within 2: {tctl:?}");
            assert_eq!(tctl.buckets.len(), 5);
            assert!((tctl.buckets[0].diff - 1.5).abs() < 1e-9);
            // PPT 166 W against 160 W: +3.75 % within 5 %.
            assert_eq!(verdict_of(&r, "PPT").verdict, Verdict::Pass);
            // DIMM 1 (41.25 vs 41) passes; DIMM 2 (46 vs the second column, 43.5) is 2.5 degC off.
            assert_eq!(verdict_of(&r, "DIMM 1").verdict, Verdict::Pass);
            assert_eq!(verdict_of(&r, "DIMM 2").verdict, Verdict::Fail);
            assert_eq!(
                verdict_of(&r, "DIMM 2").column.as_deref(),
                Some("SPD Hub Temperature [\u{b0}C] @2")
            );
            // GPU fan 1240 against 1250 (written with a space as grouping in the comma log): -0.8 %.
            assert_eq!(verdict_of(&r, "GPU fan").verdict, Verdict::Pass);
            // No such column in this log, no such Perfy series.
            assert!(matches!(
                verdict_of(&r, "CCD 1").verdict,
                Verdict::Missing(_)
            ));
            assert!(matches!(
                verdict_of(&r, "PawnIO").verdict,
                Verdict::Missing(_)
            ));
            let text = report(&r, &["test".to_owned()]);
            assert!(text.contains("| DIMM 2 temperature (SPD5118 0x51) |"));
            assert!(text.contains("**fail**"));
        }
    }

    #[test]
    fn unsteady_buckets_do_not_decide_and_a_steady_offset_fails() {
        let log = parse_log(
            &synthetic_log(false, 180, |_| 70.0),
            DateOrder::Auto,
            Zone::Europe,
        )
        .expect("log");
        let pairs: Vec<Pair> = parse_map(MAP)
            .expect("map")
            .into_iter()
            .filter(|p| p.metric == "cpu.tctl" && p.source.as_deref() == Some("rmsdk"))
            .collect();
        // First minute: Perfy swings 60-80 degC (unsteady, ignored); then 3 degC above HWiNFO (steady, fails).
        let swinging = perfy_rows(180, |t| {
            if t < 60 {
                if t % 2 == 0 { 60.0 } else { 80.0 }
            } else {
                73.0
            }
        });
        let r = compare(&pairs, &log, &swinging, T0, T0 + 180, 60);
        assert_eq!(r[0].buckets.len(), 3);
        assert!(!r[0].buckets[0].steady);
        assert!(r[0].buckets[1].steady);
        assert_eq!(r[0].verdict, Verdict::Fail);
        // Only the swinging minute: no steady bucket, so nothing is decided.
        let r = compare(&pairs, &log, &swinging, T0, T0 + 60, 60);
        assert_eq!(
            r[0].verdict,
            Verdict::Missing("no steady bucket".to_owned())
        );
    }

    #[test]
    fn a_log_without_date_and_time_columns_is_refused() {
        assert!(parse_log("a,b,c\n1,2,3\n", DateOrder::Auto, Zone::Utc).is_err());
        assert!(
            parse_log(
                "Date,Time,X [W]\nDate,Time,X [W]\n",
                DateOrder::Auto,
                Zone::Utc
            )
            .is_err()
        );
    }
}
