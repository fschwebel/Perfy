//! The list of the facts that end against what it lists (item 724).

use super::*;
use crate::advice::facts::CpuPosition;
use std::path::{Path, PathBuf};

fn day(text: &str) -> Date {
    Date::parse(text).expect("date")
}

/// The entry of `list` with these dates whose name holds `name`.
fn entry<'l>(
    list: &'l [DatedFact],
    name: &str,
    as_of: Date,
    last_day: impl Into<Option<Date>>,
) -> &'l DatedFact {
    let last_day = last_day.into();
    list.iter()
        .find(|d| d.name.contains(name) && d.as_of == as_of && d.last_day == last_day)
        .unwrap_or_else(|| panic!("no entry for {name}, {as_of} to {last_day:?}: {list:#?}"))
}

/// The last day on which a release or a fixed version confirms "current"; none for a lower bound only.
fn current_until<T>(f: &Fact<T>) -> Option<Date> {
    (!f.is_lower_bound_only()).then(|| f.confirms_current_until())
}

/// The `.rs` files under `dir` that are not test files, with their text.
fn sources(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).expect("source folder") {
            let path = e.expect("entry").path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                stack.push(path);
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
                let text = std::fs::read_to_string(&path).expect("source");
                out.push((path, text));
            }
        }
    }
    out
}

#[test]
fn every_fact_that_is_not_fixed_is_in_the_list_until_the_day_the_rules_use() {
    let facts = PlatformFacts::builtin();
    let list = of(&facts);
    let mut listed = 0usize;
    for f in &facts.bios {
        entry(&list, f.value.vendor.name(), f.as_of, current_until(f));
        listed += 1;
    }
    for f in facts.oem.iter().filter(|f| f.value.bios.is_some()) {
        entry(&list, f.value.vendor.name(), f.as_of, current_until(f));
        listed += 1;
    }
    for f in &facts.microcode {
        entry(&list, &f.value.advisory, f.as_of, current_until(f));
        listed += 1;
    }
    for f in &facts.tools {
        entry(&list, f.value.tool.name(), f.as_of, current_until(f));
        listed += 1;
    }
    for f in &facts.cpus {
        entry(&list, &f.value.cpu, f.as_of, f.expires());
        listed += 1;
    }
    for f in &facts.boards {
        entry(&list, f.value.vendor.name(), f.as_of, f.expires());
        listed += 1;
    }
    // The other kinds are fixed specifications, so the list holds nothing else.
    assert_eq!(list.iter().map(|d| d.count).sum::<usize>(), listed);
    for d in &list {
        match d.last_day {
            Some(last_day) => assert!(last_day > d.as_of, "{}", d.name),
            None => assert!(d.read_on.is_some_and(|r| r > d.as_of), "{}", d.name),
        }
    }
}

/// 724: a source that was already too old on the day it was read has no end, and its entry says both days.
#[test]
fn a_lower_bound_only_is_listed_without_an_end_after_the_facts_that_end() {
    let list = builtin();
    let without: Vec<&DatedFact> = list.iter().filter(|d| d.last_day.is_none()).collect();
    assert!(
        without
            .iter()
            .any(|d| d.name.contains("the fix of AMD-SB-7055")),
        "{without:#?}"
    );
    let first = list
        .iter()
        .position(|d| d.last_day.is_none())
        .expect("one without an end");
    assert!(list.iter().skip(first).all(|d| d.last_day.is_none()));
    let text = table(&without.into_iter().cloned().collect::<Vec<_>>());
    assert!(
        text.contains("\n-\t2025-11-13\t2027-01-01\tfirst microcode with the fix of AMD-SB-7055"),
        "{text}"
    );
}

#[test]
fn facts_with_one_name_and_date_are_one_entry_and_fixed_ones_are_left_out() {
    let fact = |cpu: &str, as_of: &str| {
        Fact::new(
            CpuPosition {
                cpu: cpu.to_owned(),
                line_up: String::new(),
                socket: String::new(),
            },
            day(as_of),
            "a source",
            None,
        )
    };
    let facts = PlatformFacts {
        cpus: vec![
            fact("A", "2026-01-01"),
            fact("A", "2026-01-01"),
            fact("A", "2026-01-02"),
            fact("B", "2026-01-01").valid_for(10),
            fact("C", "2026-01-01").fixed(),
        ],
        ..PlatformFacts::none()
    };
    let found: Vec<(String, usize, String)> = of(&facts)
        .into_iter()
        .map(|d| (d.name, d.count, d.last_day.expect("an end").to_string()))
        .collect();
    let name = |cpu: &str| format!("processor line-up around the {cpu}");
    assert_eq!(
        found,
        [
            (name("A"), 2, "2026-04-01".to_owned()),
            (name("A"), 1, "2026-04-02".to_owned()),
            (name("B"), 1, "2026-01-11".to_owned()),
        ]
    );
}

#[test]
fn every_as_of_line_of_the_data_files_is_in_the_list() {
    let list = builtin();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let mut lines = 0usize;
    for e in std::fs::read_dir(&data).expect("data folder") {
        let text = std::fs::read_to_string(e.expect("entry").path()).expect("data file");
        for line in text.lines().filter_map(|l| l.strip_prefix("# as_of\t")) {
            let mut f = line.split('\t');
            let (vendor, as_of) = (f.next().expect("vendor"), f.next().expect("date"));
            let as_of = day(as_of);
            let last_day = as_of.add_days(crate::advice::facts::CURRENT_DAYS);
            // A catalog read after that day (`# read_on`) has no end.
            let read = text
                .lines()
                .find_map(|l| l.strip_prefix(&format!("# read_on\t{vendor}\t")))
                .map(day);
            let found = entry(
                &list,
                &format!("newest BIOS releases of {vendor} "),
                as_of,
                read.is_none_or(|r| r <= last_day).then_some(last_day),
            );
            assert_eq!(found.read_on, read, "{vendor}");
            lines += 1;
        }
    }
    assert!(lines >= 10, "{lines} as_of lines");
}

/// A fact made anywhere else would be missing from [`builtin`].
#[test]
fn facts_are_made_only_where_the_list_reads_them() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<String> = sources(&src)
        .into_iter()
        .filter(|(_, text)| {
            let code = text.split("#[cfg(test)]").next().unwrap_or(text);
            code.contains("Fact::new(")
        })
        .map(|(path, _)| {
            path.file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    files.sort();
    assert_eq!(
        files,
        ["boards.rs", "cpus.rs", "facts.rs", "oem.rs", "oemtool.rs"],
        "list the new file's facts in advice::fact_dates, then name it here"
    );
}

/// The end of each signer window and version range in every crate is one of the two listed constants.
#[test]
fn every_library_window_of_the_sources_is_in_the_list() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates folder");
    let mut ends = std::collections::BTreeSet::new();
    for e in std::fs::read_dir(crates).expect("crates folder") {
        let src = e.expect("entry").path().join("src");
        if !src.is_dir() {
            continue;
        }
        for (path, text) in sources(&src) {
            // The types and the checks of the windows, with their own test windows.
            if path.ends_with("perfy-win/src/vendor.rs") {
                continue;
            }
            for line in text.lines() {
                if let Some((_, end)) = line.split_once("ends_unix_s: ") {
                    ends.insert(end.trim().trim_end_matches(',').to_owned());
                }
            }
        }
    }
    assert_eq!(
        ends.into_iter().collect::<Vec<_>>(),
        ["RANGE_ENDS", "trust::WINDOW_ENDS"],
        "list the new window in advice::fact_dates::library_windows, then name its constant here"
    );
    let list = builtin();
    for (dll, ends) in [
        (amd_runtime::ADLX_DLL, amd_runtime::WINDOW_ENDS),
        (nvml_runtime::NVML_DLL, nvml_runtime::RANGE_ENDS),
    ] {
        let d = list
            .iter()
            .find(|d| d.name.contains(dll))
            .unwrap_or_else(|| panic!("{dll}"));
        assert_eq!(
            d.last_day.expect("an end").add_days(1).start(),
            Timestamp::from_secs(ends)
        );
    }
}

#[test]
fn the_list_is_sorted_by_the_last_day_and_its_table_has_six_plain_columns() {
    let list = builtin();
    let ends: Vec<Date> = list.iter().filter_map(|d| d.last_day).collect();
    assert!(ends.is_sorted());
    assert!(list.iter().any(|d| d.name.contains("Intel's fix")));
    let text = table(&list);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(COLUMNS));
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 6, "{line}");
        assert!(f.iter().all(|c| !c.is_empty()), "{line}");
    }
    assert_eq!(text.lines().count(), list.len() + 1);
}
