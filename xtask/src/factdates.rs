//! The built-in facts that end (item 724, BC-3986): `cargo xtask facts --dates` prints them all, and `cargo xtask msi`
//! names those that end within [`WARN_DAYS`] days of the build and refuses a package with one that has ended, unless
//! `--accept-ended <text>` names it.
//!
//! The list is not kept here: it comes from the example `fact_dates` of `perfy-analyze`
//! (`perfy_analyze::advice::fact_dates`), which reads the facts themselves, because xtask links no Perfy crate.
//!
//! [`WARN_DAYS`] against the releases: the longest time between two packages of `docs/dev/releases.tsv` since November
//! 2026 is 20 days, so the builds of at least two packages name a fact before it ends, and a package whose build names
//! none keeps all its facts for the two months that follow. The shortest validity is 90 days (the processor line-up).

use crate::facts::{iso_days, iso_text};
use std::path::Path;
use std::process::Command;

/// A fact that ends within this many days of the build is named.
pub const WARN_DAYS: i64 = 60;

/// The first line of the example's output (`perfy_analyze::advice::fact_dates::COLUMNS`).
const COLUMNS: &str = "last_day\tas_of\tfact\tafter\trefresh";

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedFact {
    /// The last day it counts, in days since 1970-01-01.
    pub last_day: i64,
    /// The day it was last checked.
    pub as_of: i64,
    pub name: String,
    /// What Perfy does after the last day.
    pub after: String,
    pub refresh: String,
}

/// Parses the example's output; anything unexpected is an error, never an empty list.
pub fn parse(text: &str) -> Result<Vec<DatedFact>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(COLUMNS) {
        return Err(format!("the list does not start with {COLUMNS:?}"));
    }
    let facts = lines
        .map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            let [last_day, as_of, name, after, refresh] = f.as_slice() else {
                return Err(format!("not 5 columns: {line:?}"));
            };
            let day = |d: &str| iso_days(d).ok_or_else(|| format!("{d:?} is not a date: {line:?}"));
            Ok(DatedFact {
                last_day: day(last_day)?,
                as_of: day(as_of)?,
                name: (*name).to_owned(),
                after: (*after).to_owned(),
                refresh: (*refresh).to_owned(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if facts.is_empty() {
        return Err("the list is empty".to_owned());
    }
    Ok(facts)
}

/// Builds and runs the example, and parses what it prints.
pub fn read(repo: &Path) -> Result<Vec<DatedFact>, String> {
    let out = Command::new(env!("CARGO"))
        .args([
            "run",
            "--quiet",
            "--locked",
            "--offline",
            "-p",
            "perfy-analyze",
            "--example",
            "fact_dates",
        ])
        .current_dir(repo)
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "the list of the built-in facts that end could not be built ({}):\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
        .map_err(|e| format!("the list of the built-in facts that end does not parse: {e}"))
}

/// "counts until 2027-02-03, for 33 more days", "counts until 2027-01-01, today" or "ended on 2026-12-31".
fn until(f: &DatedFact, today: i64) -> String {
    let last = iso_text(f.last_day);
    match f.last_day - today {
        0 => format!("counts until {last}, today"),
        1 => format!("counts until {last}, for 1 more day"),
        n if n > 0 => format!("counts until {last}, for {n} more days"),
        _ => format!("ended on {last}"),
    }
}

/// A fact in three lines: its dates, what follows its end and how to refresh it.
fn describe(f: &DatedFact, today: i64) -> String {
    format!(
        "{}: {} (checked on {})\n    {}: {}\n    to refresh it: {}",
        f.name,
        until(f, today),
        iso_text(f.as_of),
        if f.last_day < today {
            "since then"
        } else {
            "after that day"
        },
        f.after,
        f.refresh
    )
}

/// The whole list for `cargo xtask facts --dates`.
pub fn listing(facts: &[DatedFact], today: i64) -> String {
    let soon = facts
        .iter()
        .filter(|f| (0..=WARN_DAYS).contains(&(f.last_day - today)))
        .count();
    let ended = facts.iter().filter(|f| f.last_day < today).count();
    let mut out = String::new();
    for f in facts {
        out.push_str(&describe(f, today));
        out.push('\n');
    }
    out.push_str(&format!(
        "{} built-in facts or groups of facts with an end date on {} (UTC): {ended} ended, {soon} that end within \
         {WARN_DAYS} days\n",
        facts.len(),
        iso_text(today)
    ));
    out
}

/// What the package build prints, or why it refuses: every fact that ends within [`WARN_DAYS`] days is named; one that
/// has ended refuses the package unless its name holds one of `accepted` (`--accept-ended`).
pub fn judge(facts: &[DatedFact], today: i64, accepted: &[String]) -> Result<Vec<String>, String> {
    let is_accepted = |f: &DatedFact| {
        accepted
            .iter()
            .any(|a| !a.trim().is_empty() && f.name.contains(a.trim()))
    };
    let refused: Vec<String> = facts
        .iter()
        .filter(|f| f.last_day < today && !is_accepted(f))
        .map(|f| describe(f, today))
        .collect();
    if !refused.is_empty() {
        return Err(format!(
            "{} built-in fact(s) have ended, so this package would be built with facts that no longer count:\n  {}\n\
             Refresh them and commit, or add --accept-ended \"<part of the name>\" for each one that stays as it is.",
            refused.len(),
            refused.join("\n  ")
        ));
    }
    let named: Vec<String> = facts
        .iter()
        .filter(|f| f.last_day - today <= WARN_DAYS)
        .map(|f| {
            let note = if f.last_day < today { "accepted: " } else { "" };
            format!("{note}{}", describe(f, today))
        })
        .collect();
    Ok(if named.is_empty() {
        vec![format!(
            "no built-in fact ends within {WARN_DAYS} days ({} have an end date)",
            facts.len()
        )]
    } else {
        named
    })
}

/// `cargo xtask facts --dates`.
pub fn run(repo: &Path, today: i64) -> bool {
    match read(repo) {
        Ok(facts) => {
            print!("{}", listing(&facts, today));
            true
        }
        Err(e) => {
            eprintln!("facts: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> i64 {
        iso_days(text).expect("date")
    }

    fn fact(name: &str, last_day: &str) -> DatedFact {
        DatedFact {
            last_day: day(last_day),
            as_of: day("2026-10-06"),
            name: name.to_owned(),
            after: "Perfy no longer uses it".to_owned(),
            refresh: "run the fetcher".to_owned(),
        }
    }

    #[test]
    fn the_list_of_the_example_is_parsed_strictly() {
        let text = format!("{COLUMNS}\n2027-02-03\t2026-10-06\ta fact\tPerfy stops\trun it\n");
        let facts = parse(&text).expect("a list");
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].last_day, day("2027-02-03"));
        assert_eq!(facts[0].as_of, day("2026-10-06"));
        assert_eq!(facts[0].name, "a fact");
        for bad in [
            String::new(),
            "warning: something\n".to_owned(),
            format!("{COLUMNS}\n"),
            format!("{COLUMNS}\n2027-02-03\t2026-10-06\ta fact\tPerfy stops\n"),
            format!("{COLUMNS}\n2027-02-30\t2026-10-06\ta fact\tPerfy stops\trun it\n"),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_build_names_a_fact_from_sixty_days_before_its_end() {
        let facts = [fact("the BIOS releases", "2027-03-02")];
        let named = |today: &str| judge(&facts, day(today), &[]).expect("no refusal");
        assert_eq!(
            named("2026-12-31"),
            ["no built-in fact ends within 60 days (1 have an end date)"]
        );
        let first = named("2027-01-01");
        assert_eq!(first.len(), 1);
        assert!(
            first[0].starts_with(
                "the BIOS releases: counts until 2027-03-02, for 60 more days (checked on 2026-10-06)\n"
            ),
            "{}",
            first[0]
        );
        assert!(first[0].contains("after that day: Perfy no longer uses it"));
        assert!(first[0].contains("to refresh it: run the fetcher"));
        assert!(named("2027-03-01")[0].contains("for 1 more day"));
        assert!(named("2027-03-02")[0].contains("counts until 2027-03-02, today"));
    }

    #[test]
    fn the_build_refuses_a_fact_that_has_ended_unless_the_option_names_it() {
        let facts = [
            fact("newest BIOS releases of A boards", "2027-02-03"),
            fact("newest BIOS releases of B boards", "2027-02-03"),
            fact("the line-up", "2027-12-31"),
        ];
        let today = day("2027-02-04");
        let refusal = judge(&facts, today, &[]).expect_err("refused");
        assert!(
            refusal.starts_with("2 built-in fact(s) have ended"),
            "{refusal}"
        );
        assert!(refusal.contains("B boards: ended on 2027-02-03"));
        assert!(refusal.contains("since then: Perfy no longer uses it"));
        assert!(!refusal.contains("the line-up"));
        let one = judge(&facts, today, &["A boards".to_owned()]).expect_err("B is refused");
        assert!(
            one.starts_with("1 built-in fact(s)") && !one.contains("A boards"),
            "{one}"
        );
        let both = ["A boards".to_owned(), "B boards".to_owned()];
        let named = judge(&facts, today, &both).expect("accepted");
        assert_eq!(named.len(), 2);
        assert!(
            named
                .iter()
                .all(|n| n.starts_with("accepted: newest BIOS releases of "))
        );
        assert!(
            judge(&facts, today, &[" ".to_owned()]).is_err(),
            "an empty text names nothing"
        );
    }

    #[test]
    fn the_listing_holds_every_fact_and_counts_the_ones_that_end() {
        let facts = [
            fact("the first", "2026-12-31"),
            fact("the second", "2027-02-03"),
            fact("the third", "2028-01-01"),
        ];
        let text = listing(&facts, day("2027-01-01"));
        for name in ["the first", "the second", "the third"] {
            assert!(text.contains(name), "{text}");
        }
        assert!(
            text.ends_with(
                "3 built-in facts or groups of facts with an end date on 2027-01-01 (UTC): 1 ended, 1 that end \
                 within 60 days\n"
            ),
            "{text}"
        );
    }
}
