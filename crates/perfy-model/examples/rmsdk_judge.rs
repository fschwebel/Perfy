//! `rmsdk_judge` (item 301): judges the Ryzen Master records of `perfy export` CSV files with
//! `perfy_model::rmsdk::judge`, as the store's one-time repair judges the stored ones, and prints what it refuses
//! and drops. A development check of the judgement on real data; it reads files only and never ships.
//!
//! ```text
//! cargo run -p perfy-model --example rmsdk_judge -- <export.csv>...
//! ```
//!
//! Each file is a `perfy export` of the `rmsdk` series (`utc,metric,entity,source,unit,value,text`); rows of other
//! sources are skipped. A record is the `rmsdk` values of one second. The export leaves out the samples the store
//! flagged IMPLAUSIBLE (DEC-125), so a record whose value was flagged is judged without it: the "field sets" lines
//! count the records by the fields they hold, which bounds what the export cannot show. The fields the machine reports
//! (item 304) are taken as the repair takes them: those with a value other than 0, as stored, in any of the files
//! (the export holds the usable samples only, as the repair's count does). Exports hold the times of the PC's
//! activity: they stay under the gitignored `target\captures\`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

use perfy_model::rmsdk::{COUNT, FIELDS, Field, Refusal, Reported, Values, Verdict, judge};
use std::collections::BTreeMap;

/// The reasons in report order.
const REASONS: [&str; 6] = [
    "every reading 0",
    "low limit",
    "high limit",
    "out of range",
    "single limit below 0",
    "0 in a reported field",
];

fn reason(r: &Refusal) -> usize {
    match r {
        Refusal::Unfilled => 0,
        Refusal::LowLimit(..) => 1,
        Refusal::HighLimit(..) => 2,
        Refusal::OutOfRange(..) => 3,
        Refusal::NegativeLimit(..) => 4,
        Refusal::Zero(..) => 5,
    }
}

/// The `rmsdk` values of a file's rows: the field, the second and the value of each.
fn rows(text: &str) -> impl Iterator<Item = (Field, i64, &str, f64)> + '_ {
    text.lines().skip(1).filter_map(|line| {
        let cols: Vec<&str> = line.split(',').collect();
        let [utc, metric, _entity, source, _unit, value, ..] = cols.as_slice() else {
            return None;
        };
        if *source != "rmsdk" {
            return None;
        }
        Some((
            Field::from_metric(metric)?,
            seconds(utc)?,
            *utc,
            value.parse::<f64>().ok()?,
        ))
    })
}

#[derive(Default)]
struct Totals {
    records: u64,
    refused: [u64; 6],
    dropped: BTreeMap<&'static str, u64>,
    /// Records by the fields they hold (a bit per field of `FIELDS`).
    sets: BTreeMap<u16, u64>,
    /// Refusals by the field they name and its value as printed.
    named: BTreeMap<String, u64>,
}

impl Totals {
    fn add(&mut self, other: &Totals) {
        self.records += other.records;
        for (a, b) in self.refused.iter_mut().zip(other.refused) {
            *a += b;
        }
        for (k, v) in &other.dropped {
            *self.dropped.entry(k).or_default() += v;
        }
        for (k, v) in &other.sets {
            *self.sets.entry(*k).or_default() += v;
        }
        for (k, v) in &other.named {
            *self.named.entry(k.clone()).or_default() += v;
        }
    }

    fn print(&self, label: &str) {
        let refused: u64 = self.refused.iter().sum();
        println!(
            "{label}: {} record(s), {refused} refused ({}), {} value(s) dropped",
            self.records,
            REASONS
                .iter()
                .zip(self.refused)
                .map(|(r, n)| format!("{r} {n}"))
                .collect::<Vec<_>>()
                .join(", "),
            self.dropped.values().sum::<u64>()
        );
        for (field, n) in &self.dropped {
            println!("  dropped {field}: {n}");
        }
        for (what, n) in &self.named {
            println!("  refused on {what}: {n}");
        }
        for (set, n) in &self.sets {
            let names: Vec<&str> = FIELDS
                .into_iter()
                .filter(|f| set & (1 << f.index()) != 0)
                .map(Field::name)
                .collect();
            println!("  field set [{}]: {n}", names.join(", "));
        }
    }
}

/// Seconds since the epoch of `YYYY-MM-DDTHH:MM:SSZ`.
fn seconds(utc: &str) -> Option<i64> {
    let b = utc.as_bytes();
    if b.len() != 20 || b[19] != b'Z' {
        return None;
    }
    let num = |from: usize, to: usize| utc.get(from..to)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    // Days from the civil date (proleptic Gregorian).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3_600 + mi * 60 + s)
}

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: rmsdk_judge <export.csv>...");
        std::process::exit(2);
    }
    // Item 304: the fields reported, as the repair takes them from the store.
    let mut reported = Reported::NONE;
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        for (field, _, _, v) in rows(&text) {
            if field.as_stored(v) != 0.0 {
                reported = reported.with(field);
            }
        }
    }
    let names: Vec<&str> = reported.fields().map(Field::name).collect();
    println!("reported fields: {}", names.join(", "));
    let mut all = Totals::default();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut records: BTreeMap<i64, (String, Values)> = BTreeMap::new();
        for (field, t, utc, v) in rows(&text) {
            let entry = records
                .entry(t)
                .or_insert_with(|| (utc.to_owned(), [None; COUNT]));
            entry.1[field.index()] = Some(v);
        }
        let mut day = Totals::default();
        // Runs of refused records: start, last second, utc text, reasons, the first record's values.
        let mut runs: Vec<(i64, i64, String, [u64; 6], String)> = Vec::new();
        for (t, (utc, values)) in &records {
            day.records += 1;
            let set = FIELDS
                .into_iter()
                .filter(|f| values[f.index()].is_some())
                .fold(0u16, |s, f| s | (1 << f.index()));
            *day.sets.entry(set).or_default() += 1;
            match judge(values, reported) {
                Verdict::Keep(dropped) => {
                    for f in dropped.fields() {
                        *day.dropped.entry(f.name()).or_default() += 1;
                    }
                }
                Verdict::Refuse(r) => {
                    let k = reason(&r);
                    day.refused[k] += 1;
                    if r.field().is_some() {
                        *day.named.entry(r.detail()).or_default() += 1;
                    }
                    match runs.last_mut() {
                        Some(run) if run.1 + 1 == *t => {
                            run.1 = *t;
                            run.3[k] += 1;
                        }
                        _ => {
                            let mut reasons = [0; 6];
                            reasons[k] = 1;
                            let shown: Vec<String> = FIELDS
                                .into_iter()
                                .filter_map(|f| {
                                    Some(format!("{} {}", f.name(), values[f.index()]?))
                                })
                                .collect();
                            runs.push((*t, *t, utc.clone(), reasons, shown.join("; ")));
                        }
                    }
                }
            }
        }
        day.print(path);
        for (start, last, utc, reasons, first) in &runs {
            println!(
                "  run from {utc}, {} s: {} | first record: {first}",
                last - start + 1,
                REASONS
                    .iter()
                    .zip(reasons)
                    .filter(|(_, n)| **n > 0)
                    .map(|(r, n)| format!("{r} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        all.add(&day);
    }
    all.print("all files");
}
