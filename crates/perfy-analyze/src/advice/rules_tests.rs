// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::boards::Vendor as BoardVendor;
use crate::advice::cause::EpisodeStats;
use crate::advice::facts::{
    BiosRelease, CURRENT_DAYS, Fact, MicrocodeFix, PlatformFacts, SmrDrive,
};
use crate::advice::inputs::{
    CommitDetail, CommitHolder, CounterSpan, DiskSummary, EpisodeDays, MemorySummary,
    NetworkSummary, NotRead, StressCommit, WorkloadUse,
};
use crate::workload::Workload;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

fn today() -> Date {
    Date::of(Timestamp::from_secs(NOW))
}

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

fn keys(item: &Item) -> Vec<&str> {
    item.inventory_keys().collect()
}

// --- D1 ---

fn bios(date: &str, microcode: &str) -> Snapshot {
    snap(&[
        ("bios.version", "1.A50"),
        ("bios.date", date),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("cpu.microcode", microcode),
    ])
}

/// The built-in facts with one pinned board BIOS fact (1.A93 dated 2026-09-03, as of 2026-10-03), so that the D1
/// tests do not depend on the refreshed `data/boards.tsv`.
fn pinned() -> PlatformFacts {
    let mut f = PlatformFacts::builtin();
    f.bios = vec![
        Fact::new(
            BiosRelease {
                vendor: BoardVendor::Msi,
                board: "MPG X870E CARBON WIFI (MS-7E49)".to_owned(),
                version: "1.A93".to_owned(),
                date: Date::new(2026, 9, 3).expect("valid"),
            },
            Date::new(2026, 10, 3).expect("valid"),
            "test source",
            None,
        )
        .valid_for(CURRENT_DAYS),
    ];
    f
}

#[test]
fn d1_advises_an_update_when_the_bios_is_older_than_the_facts() {
    let s = bios("2025-02-14", "0x0B404027");
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Warning, "microcode below the fix");
    assert_eq!(
        item.confidence,
        Some(ConfidenceClass::Medium),
        "the microcode fact carries a caveat"
    );
    assert!(keys(&item).contains(&"bios.date"));
    assert!(item.actions.iter().any(|a| a.contains("Suspend-BitLocker")));
}

/// The `.ps1` names in a source text: each word of letters, digits, `-`, `_` and `.` that ends in `.ps1` after a
/// name (a sentence's full stop left out).
fn script_names(src: &str) -> Vec<String> {
    src.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| {
            word.strip_suffix(".ps1")
                .is_some_and(|stem| !stem.is_empty())
        })
        .map(str::to_owned)
        .collect()
}

/// The file names of every `.ps1` and `.psm1` file under `dir`.
fn script_files(dir: &std::path::Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("scripts folder") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            script_files(&path, out);
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            out.push(name.to_owned());
        }
    }
}

/// BC-2400 (SG6D-F04): every script a text of a shipped crate names exists: D1 named the staged
/// prepare-bios-update.ps1, which was never written and which DEC-148 dropped from V1.
#[test]
fn every_script_a_shipped_text_names_exists() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates folder");
    let mut scripts = Vec::new();
    script_files(&crates.join("..").join("scripts"), &mut scripts);
    assert!(
        scripts.iter().any(|s| s == "fix-path-acl.ps1"),
        "{scripts:?}"
    );
    assert_eq!(
        script_names("run fix-path-acl.ps1, then `a_b.ps1`; .ps1 alone"),
        ["fix-path-acl.ps1", "a_b.ps1"]
    );
    let mut checked = 0usize;
    for name in [
        "perfy",
        "perfy-analyze",
        "perfy-collector",
        "perfy-collect",
        "perfy-agent",
        "perfy-broker",
        "perfy-store",
        "perfy-model",
    ] {
        let mut stack = vec![crates.join(name).join("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("source folder") {
                let path = entry.expect("entry").path();
                let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if path.is_dir() {
                    stack.push(path);
                } else if file.ends_with(".rs") && !file.ends_with("_tests.rs") {
                    let src = std::fs::read_to_string(&path).expect("source");
                    for script in script_names(&src) {
                        checked = checked.saturating_add(1);
                        assert!(
                            scripts.contains(&script),
                            "{} names {script}, which is not in scripts/",
                            path.display()
                        );
                    }
                }
            }
        }
    }
    assert!(checked > 0, "the scan found the scripts the sources name");
}

#[test]
fn d1_is_ok_for_a_current_bios_and_microcode() {
    let s = bios("2026-09-03", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert_eq!(item.state, State::Ok);
}

/// D1's texts at their bounds: a BIOS dated today is 0 days old; a fact recorded today has no age; a current BIOS read
/// whole has no note on details not read.
#[test]
fn d1_words_ages_of_zero_days_and_reads_a_current_bios_whole() {
    let today_bios = d1(
        Inv(Some(&bios("2026-10-04", "0x0B404035"))),
        &pinned(),
        today(),
    );
    assert!(
        has_evidence(&today_bios, "0 days on 2026-10-04"),
        "{:?}",
        today_bios.evidence
    );
    let current = d1(
        Inv(Some(&bios("2026-09-03", "0x0B404035"))),
        &pinned(),
        days_after_as_of(0),
    );
    assert!(
        current.summary.contains("(recorded on 2026-10-03)."),
        "{}",
        current.summary
    );
    assert!(
        current.notes.iter().all(|n| n != NOT_READ),
        "{:?}",
        current.notes
    );
}

/// 250 (AR-10): a BIOS newer than the facts file's newest release, with a microcode below the fix, asks for a release
/// once one is published.
#[test]
fn d1_with_a_bios_newer_than_the_facts_and_an_old_microcode_asks_for_a_newer_release() {
    let s = bios("2026-09-20", "0x0B404027");
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert!(
        item.summary
            .starts_with("The installed BIOS is newer than 1.A93")
            && item.summary.contains("once a newer release is published"),
        "{}",
        item.summary
    );
}

#[test]
fn d1_without_facts_has_insufficient_evidence_but_states_the_bios_age() {
    let s = bios("2025-02-14", "0x0B404027");
    let item = d1(Inv(Some(&s)), &PlatformFacts::none(), today());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value == "597 days on 2026-10-04")
    );
}

/// The built-in BIOS and microcode facts are as of 2026-10-03; `today()` is 2026-10-04.
fn days_after_as_of(days: i64) -> Date {
    Date::new(2026, 10, 3).expect("valid").add_days(days)
}

fn has_evidence(item: &Item, text: &str) -> bool {
    item.evidence.iter().any(|e| e.value.contains(text))
}

#[test]
fn d1_uses_a_121_day_old_fact_to_confirm_an_outdated_bios() {
    let s = bios("2025-02-14", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(121));
    assert_eq!(item.state, State::Advised);
}

#[test]
fn d1_states_an_old_bios_fact_as_a_lower_bound() {
    let s = bios("2025-02-14", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(121));
    assert!(has_evidence(
        &item,
        "at least 1.A93 dated 2026-09-03 existed on 2026-10-03; a newer one may exist"
    ));
}

#[test]
fn d1_uses_a_fact_of_any_age_to_confirm_an_outdated_bios() {
    let s = bios("2025-02-14", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(3650));
    assert_eq!(item.state, State::Advised);
}

#[test]
fn d1_cannot_confirm_a_current_bios_from_a_fact_older_than_120_days() {
    let s = bios("2026-09-03", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(121));
    assert_eq!(
        (item.state, item.summary.as_str()),
        (
            State::InsufficientEvidence,
            "The BIOS is at least as new as the release known on 2026-10-03, but that fact is older than 120 \
              days: Perfy cannot confirm it is current."
        )
    );
}

#[test]
fn d1_names_the_age_of_a_fact_too_old_to_confirm_a_current_bios() {
    let s = bios("2026-09-03", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(121));
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("at most 120 days old (the facts file's is 121 days old)"))
    );
}

#[test]
fn d1_confirms_a_current_bios_from_a_fact_exactly_120_days_old() {
    let s = bios("2026-09-03", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(120));
    assert_eq!(item.state, State::Ok);
}

#[test]
fn d1_states_a_fresh_fact_as_current_as_of_its_date() {
    let s = bios("2026-09-03", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert!(has_evidence(
        &item,
        "1.A93 dated 2026-09-03, current as of 2026-10-03"
    ));
}

#[test]
fn d1_uses_an_old_microcode_fact_to_confirm_microcode_below_the_fix() {
    let s = bios("2026-09-03", "0x0B404027");
    let item = d1(Inv(Some(&s)), &pinned(), days_after_as_of(400));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
}

#[test]
fn d1_does_not_call_microcode_current_from_a_microcode_fact_older_than_120_days() {
    let s = bios("2026-09-03", "0x0B404032");
    let mut facts = pinned();
    facts.microcode = vec![Fact::new(
        MicrocodeFix {
            revision: 0x0B40_4032,
            advisory: "AMD-SB-7033 (EntrySign)".to_owned(),
            later: None,
        },
        days_after_as_of(0),
        "test source",
        None,
    )];
    let item = d1(Inv(Some(&s)), &facts, days_after_as_of(121));
    let note = "The microcode includes AMD's security fix AMD-SB-7033 (EntrySign), but the microcode fact is 121 days \
                old: a later advisory may need a newer revision.";
    assert!(item.notes.iter().any(|n| n == note), "{:?}", item.notes);
    let fresh = d1(Inv(Some(&s)), &facts, days_after_as_of(120));
    assert!(
        !fresh.notes.iter().any(|n| n.contains("days old")),
        "{:?}",
        fresh.notes
    );
}

/// 724: AMD published a later fix without a revision Perfy knows: a microcode with the known fixes is not called
/// current, the note names the later fix and where to read whether a BIOS has it, and a BIOS that is the newest known
/// one stays ok.
#[test]
fn d1_names_a_later_amd_fix_that_it_cannot_check() {
    let s = bios("2026-09-03", "0x0B404035");
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert_eq!(item.state, State::Ok);
    let note = "The microcode includes AMD's security fixes AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign). AMD has \
                since published another security fix, AMD-SB-7073 (August 2026), and Perfy does not know which \
                microcode revision contains it, so it cannot say whether this processor has it. To check, open the \
                support page of your board or PC and read the release notes of its BIOS versions: a BIOS contains this \
                fix when they name AMD AGESA ComboAM5PI 1.2.0.3l, 1.3.0.1d or a later version.";
    assert!(item.notes.iter().any(|n| n == note), "{:?}", item.notes);
    assert!(has_evidence(
        &item,
        "0x0B404035, AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign) (Linux kernel patch"
    ));
    assert!(has_evidence(&item, "as of 2025-11-13, read on 2027-01-01"));
}

#[test]
fn d1_matches_the_users_board_in_the_board_facts_database() {
    let s = snap(&[
        ("bios.version", "1.A50"),
        ("bios.date", "2025-02-14"),
        ("board.manufacturer", "Micro-Star International Co., Ltd."),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ]);
    let item = d1(Inv(Some(&s)), &PlatformFacts::builtin(), today());
    assert_eq!(item.state, State::Advised);
    assert!(
        item.evidence.iter().any(|e| e.source
            == Source::Fact("BIOS release known for this board".to_owned())
            && e.value.contains("official MSI ")),
        "{:#?}",
        item.evidence
    );
}

#[test]
fn d1_has_no_fact_for_an_unknown_board() {
    let s = snap(&[
        ("bios.version", "0401"),
        ("bios.date", "2025-02-14"),
        ("board.manufacturer", "ASUSTeK COMPUTER INC."),
        ("board.product", "PRIME X999-NOT A BOARD"),
    ]);
    let item = d1(Inv(Some(&s)), &PlatformFacts::builtin(), today());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("no fact for this board")),
        "{:?}",
        item.missing
    );
}

#[test]
fn d1_never_calls_the_listed_release_outdated_when_its_listed_date_is_later_than_the_build_date() {
    // ASUS lists the release date; SMBIOS reports the earlier build date of the same release.
    let s = snap(&[
        ("bios.version", "1.A93"),
        ("bios.date", "2026-08-20"),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ]);
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert_eq!(item.state, State::Ok);
}

#[test]
fn d1_reads_an_nzxt_p_version_as_the_listed_release_and_names_the_unverified_product() {
    // NZXT lists 3.90 and dates it later than the build date; the firmware reports P3.90. The board product is
    // the model name, not verified in SMBIOS: a caveat, Medium confidence.
    let mut facts = PlatformFacts::builtin();
    facts.bios = vec![
        Fact::new(
            BiosRelease {
                vendor: BoardVendor::Nzxt,
                board: "N7 B550".to_owned(),
                version: "3.90".to_owned(),
                date: Date::new(2025, 9, 9).expect("valid"),
            },
            Date::new(2026, 10, 3).expect("valid"),
            "test source",
            Some(crate::advice::boards::UNVERIFIED),
        )
        .valid_for(CURRENT_DAYS),
    ];
    let s = snap(&[
        ("bios.version", "P3.90"),
        ("bios.date", "2025-08-28"),
        ("board.manufacturer", "NZXT"),
        ("board.product", "N7 B550"),
    ]);
    let item = d1(Inv(Some(&s)), &facts, today());
    assert_eq!(item.state, State::Ok);
    assert!(has_evidence(
        &item,
        "bios.version shows the listed release 3.90"
    ));
    assert!(has_evidence(&item, crate::advice::boards::UNVERIFIED));
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
}

#[test]
fn d1_without_inventory_names_the_missing_keys() {
    let item = d1(Inv(None), &pinned(), today());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(
        item.missing,
        [
            "inventory bios.date",
            "inventory board.product",
            "inventory cpu.microcode"
        ]
    );
}

/// 382/T1-01: the installed BIOS is the newest release of the facts and the microcode is below the fix: the
/// summary said "Update the BIOS" as if a newer release were known.
#[test]
fn d1_with_the_newest_known_bios_and_an_old_microcode_asks_for_a_release_once_one_is_published() {
    let s = bios("2026-09-03", "0x0B404027");
    let item = d1(Inv(Some(&s)), &pinned(), today());
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    assert!(
        !item.summary.starts_with("Update the BIOS:")
            && item
                .summary
                .contains("not older than 1.A93 dated 2026-09-03")
            && item.summary.contains("once a newer release is published"),
        "{}",
        item.summary
    );
}

/// The inventory of an Intel processor `name` with a current BIOS of the pinned board and a microcode no fact covers.
fn intel_bios(name: &str) -> Snapshot {
    snap(&[
        ("bios.version", "1.A93"),
        ("bios.date", "2026-09-03"),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("cpu.microcode", "0x35"),
        ("cpu.name", name),
        ("cpu.vendor", "GenuineIntel"),
    ])
}

/// 382/T1-02: the note on Intel's 2024 fix told the owner of a 12th generation processor to check whether the fix
/// concerns it; only a 13th or 14th generation desktop model outside the table gets that check.
#[test]
fn d1_names_intels_2024_fix_as_a_check_only_for_13th_and_14th_generation_desktop_models() {
    let note = |name: &str| {
        d1(Inv(Some(&intel_bios(name))), &pinned(), today())
            .notes
            .join("\n")
    };
    for other in [
        "12th Gen Intel(R) Core(TM) i5-12400F",
        "Intel(R) Core(TM) Ultra 9 285K",
        "13th Gen Intel(R) Core(TM) i7-1360P",
    ] {
        let n = note(other);
        assert!(
            n.contains("this processor is not one of them") && !n.contains("check Intel's list"),
            "{other}: {n}"
        );
    }
    let n = note("13th Gen Intel(R) Core(TM) i7-13700");
    assert!(n.contains("check Intel's list"), "{n}");
}

/// 382/T1-03: the microcode passed its fact and only the BIOS had none: the summary said neither could be compared.
#[test]
fn d1_says_the_microcode_passed_when_only_the_bios_has_no_fact() {
    let s = bios("2025-02-14", "0x0B404035");
    let mut facts = pinned();
    facts.bios.clear();
    // 724: a later fix without a known revision: the microcode has the known fixes and is not called complete.
    let item = d1(Inv(Some(&s)), &facts, today());
    assert_eq!(
        (item.state, item.summary.as_str()),
        (
            State::InsufficientEvidence,
            "The microcode includes AMD's security fixes AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign), but Perfy \
             cannot say whether it has every later fix, and the BIOS cannot be compared with a known release."
        )
    );
    let fix = &mut facts.microcode[0];
    fix.as_of = today();
    fix.value.later = None;
    let item = d1(Inv(Some(&s)), &facts, today());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(
        item.summary
            .ends_with("(EntrySign), but the BIOS cannot be compared with a known release."),
        "{}",
        item.summary
    );
}

/// 382/T1-14 (BC-3081): a fact recorded after the day of the advice gave "(-2 days old)"; an age is never negative.
#[test]
fn d1_never_states_a_negative_age_of_a_fact() {
    let before_as_of = Date::new(2026, 10, 1).expect("valid");
    for (date, microcode) in [
        ("2025-02-14", "0x0B404027"),
        ("2026-09-03", "0x0B404035"),
        ("2026-09-20", "0x0B404035"),
    ] {
        let item = d1(Inv(Some(&bios(date, microcode))), &pinned(), before_as_of);
        assert!(
            !item.summary.contains("(-") && !item.summary.contains(" -"),
            "{date}: {}",
            item.summary
        );
    }
    // The BIOS age evidence of a BIOS dated after the day of the advice.
    let item = d1(
        Inv(Some(&bios("2026-10-02", "0x0B404035"))),
        &pinned(),
        before_as_of,
    );
    assert!(
        has_evidence(&item, "dated after 2026-10-01") && !has_evidence(&item, "-1 days"),
        "{:?}",
        item.evidence
    );
}

/// 382/T1-15: the AMD microcode clause named "the first fixed revision" without the revisions or the fix.
#[test]
fn d1_names_the_running_and_the_fixed_amd_microcode() {
    let item = d1(
        Inv(Some(&bios("2025-02-14", "0x0B404027"))),
        &pinned(),
        today(),
    );
    assert!(
        item.summary
            .contains("runs microcode 0xB404027, older than 0xB404035"),
        "{}",
        item.summary
    );
}

/// 382/T1-16: the certainty reason said that the BIOS and the microcode were both compared when no microcode fact
/// covers the processor.
#[test]
fn d1_certainty_names_only_what_was_compared() {
    let item = d1(
        Inv(Some(&intel_bios("12th Gen Intel(R) Core(TM) i5-12400F"))),
        &pinned(),
        today(),
    );
    assert_eq!(item.state, State::Ok);
    let why = item.why.unwrap_or_default();
    assert!(
        !why.contains("both") && why.contains("no microcode fact covers this processor"),
        "{why}"
    );
}

/// 382/T1-04, 382/T1-17 (BC-3080): an AMD setting or AMD's name of a part on another vendor's processor; a processor of
/// unknown vendor gets both names.
#[test]
fn d1_names_the_firmware_tpm_and_the_virtualization_setting_of_the_processors_vendor() {
    let mut pairs = vec![
        ("bios.version", "1.A50"),
        ("bios.date", "2025-02-14"),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("cpu.microcode", "0x0B404027"),
    ];
    let unknown = d1(Inv(Some(&snap(&pairs))), &pinned(), today());
    let steps = unknown.actions.join("\n");
    assert!(
        steps.contains("SVM Mode") && steps.contains("Intel VT-x") && steps.contains("Intel PTT"),
        "{steps}"
    );
    pairs.push(("cpu.vendor", "AuthenticAMD"));
    let amd = d1(Inv(Some(&snap(&pairs))), &pinned(), today())
        .actions
        .join("\n");
    assert!(
        amd.contains("SVM Mode") && !amd.contains("VT-x") && !amd.contains("PTT"),
        "{amd}"
    );
}

/// Item 387 (BC-3091): D1's reason says what was compared; with neither the BIOS nor the microcode compared it said
/// "both are compared" (no caller reaches that case today; the reason must not claim a reading either way).
#[test]
fn d1_reason_never_claims_a_comparison_it_did_not_make() {
    assert_eq!(d1_compared(true, true, true), D1_COMPARED);
    let neither = d1_compared(false, false, false);
    assert!(
        !neither.contains("both are compared") && neither.starts_with("neither"),
        "{neither}"
    );
}

// --- D2 ---

fn dimms(part: &str, configured: &str, count: usize) -> Snapshot {
    let mut pairs: Vec<(String, String)> = vec![(
        "cpu.name".to_owned(),
        "AMD Ryzen 9 9950X3D 16-Core Processor".to_owned(),
    )];
    for i in 0..count {
        pairs.push((format!("memory.{i}.part_number"), part.to_owned()));
        pairs.push((format!("memory.{i}.size"), "32 GiB".to_owned()));
        pairs.push((format!("memory.{i}.speed"), "4800 MT/s".to_owned()));
        pairs.push((
            format!("memory.{i}.configured_speed"),
            configured.to_owned(),
        ));
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    snap(&refs)
}

#[test]
fn d2_advises_expo_when_memory_runs_below_its_rating() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Advised);
    assert!(item.actions.first().is_some_and(|a| a.contains("EXPO")));
    assert_eq!(
        item.ceiling
            .as_deref()
            .map(|c| c.contains("76.8 GB/s") && c.contains("96.0 GB/s")),
        Some(true)
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("above the CPU's official 5600 MT/s"))
    );
}

/// T1-06, item 387 (BC-3110): the ceiling of one module is that of one channel, and the official speed is the one
/// for one module per channel; two modules named on one channel are two per channel and compare with the official
/// speed for that population (they took the one-per-channel speed from the count of modules).
#[test]
fn d2_counts_the_modules_per_channel_from_their_channels() {
    let one = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 1);
    let item = d2(
        Inv(Some(&one)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Advised);
    // Item 410 (BC-3148): the ceiling says what kind of figure it is.
    assert!(
        item.ceiling.as_deref().is_some_and(|c| c.starts_with(
            "Single-channel memory moves at most 38.4 GB/s at 4800 MT/s and 48.0 GB/s at 6000 MT/s: up to 25 % more, \
             an upper bound from the memory's theoretical speed."
        )),
        "{:?}",
        item.ceiling
    );
    let mut pairs: Vec<(String, String)> = vec![(
        "cpu.name".to_owned(),
        "AMD Ryzen 9 9950X3D 16-Core Processor".to_owned(),
    )];
    for i in 0..2 {
        for (k, v) in [
            ("part_number", "F5-6000J3040G32GX2-FX5"),
            ("size", "32 GiB"),
            ("configured_speed", "3600 MT/s"),
            ("bank", "P0 CHANNEL A"),
        ] {
            pairs.push((format!("memory.{i}.{k}"), v.to_owned()));
        }
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let shared = snap(&refs);
    let item = d2(
        Inv(Some(&shared)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(
        item.summary.starts_with(
            "Memory runs at 3600 MT/s, the CPU's official speed with 2 modules, both on one channel"
        ),
        "{}",
        item.summary
    );
    assert!(
        item.notes.iter().any(|n| n
            == "With one module on each of two channels (see Memory slot population), the CPU's official speed is \
                5600 MT/s."),
        "{:?}",
        item.notes
    );
}

/// A 30-day window whose peak was read 10 days ago; the last day peaked at the same value.
fn soc(peak_volts: f64) -> SocVoltageSummary {
    SocVoltageSummary {
        from: Timestamp::from_secs(NOW - 30 * 86_400),
        to: Timestamp::from_secs(NOW),
        seconds: 2_000_000,
        peak_volts,
        peak_at: Timestamp::from_secs(NOW - 10 * 86_400),
        recent_peak_volts: Some(peak_volts),
        // DEC-209: a sustained excess, so that these tests see the Warning.
        sustained_minutes: 2,
    }
}

/// [`soc_alert`] on an AM5 processor (DEC-209: the item applies to AM5 only).
fn soc_item(soc: Option<&SocVoltageSummary>) -> Option<Item> {
    let inv = snap(&[("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")]);
    soc_alert(Inv(Some(&inv)), soc, None)
}

/// [`soc`] with the peak of the last day given (`None`: no sample in the last day).
fn soc_recently(peak_volts: f64, recent: Option<f64>) -> SocVoltageSummary {
    SocVoltageSummary {
        recent_peak_volts: recent,
        ..soc(peak_volts)
    }
}

/// BC-591: the D2 card says what was measured, or that nothing is recorded yet; never "not available yet".
#[test]
fn d2_tells_the_measured_soc_voltage_peak_or_that_none_is_recorded() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let note = |soc: Option<&SocVoltageSummary>| {
        d2(
            Inv(Some(&s)),
            &PlatformFacts::builtin(),
            today(),
            &with_soc(soc),
        )
        .notes
        .into_iter()
        .find(|n| n.contains("SoC voltage"))
        .expect("a SoC voltage note")
    };
    assert_eq!(
        note(Some(&soc(1.03))),
        "SoC voltage peak 1.03 V over 30 days, below the 1.30 V limit."
    );
    assert_eq!(
        note(Some(&soc(1.30))),
        "SoC voltage peak 1.30 V over 30 days, at the 1.30 V limit."
    );
    assert!(note(Some(&soc(1.35))).contains("above the 1.30 V limit"));
    // 432 (BC-3236): samples over 75 s say 75 s, not a day that was not sampled; a day is a day from 24 h on.
    let over = |seconds: i64| SocVoltageSummary {
        from: Timestamp::from_secs(NOW - seconds),
        ..soc(1.03)
    };
    assert_eq!(
        note(Some(&over(75))),
        "SoC voltage peak 1.03 V over 1 min, below the 1.30 V limit."
    );
    assert_eq!(
        note(Some(&over(86_399))),
        "SoC voltage peak 1.03 V over 24 h, below the 1.30 V limit."
    );
    assert_eq!(
        note(Some(&over(86_400))),
        "SoC voltage peak 1.03 V over 1 day, below the 1.30 V limit."
    );
    assert_eq!(
        note(None),
        "SoC voltage not recorded yet (Ryzen Master SDK)."
    );
}

#[test]
fn the_soc_alert_is_a_warning_only_above_the_limit() {
    assert!(soc_item(None).is_none());
    assert!(soc_item(Some(&soc(1.30))).is_none());
    assert!(soc_item(Some(&soc(1.2999999999))).is_none());
    let item = soc_item(Some(&soc(1.31))).expect("an alert");
    assert_eq!(item.state, State::Alert);
    assert_eq!(item.severity, Severity::Warning);
    assert_eq!(item.name(), "D2 SoC voltage");
    assert!(item.summary.contains("1.31 V on 2026-"), "{}", item.summary);
    assert!(item.summary.contains("(highest over 30 days)"));
}

/// BC-590: a peak that the last day shows back within the limit is information, not a standing Warning; with no
/// sample in the last day the current state is unknown and the Warning stays.
#[test]
fn a_soc_peak_that_is_back_within_the_limit_is_information() {
    let item = soc_item(Some(&soc_recently(1.35, Some(1.10)))).expect("an item");
    assert_eq!(item.state, State::Ok);
    assert_eq!(item.severity, Severity::Info);
    assert!(item.actions.is_empty());
    assert!(
        item.summary
            .contains("the last 24 h stayed at or below 1.30 V (peak 1.10 V)"),
        "{}",
        item.summary
    );
    assert_eq!(
        soc_item(Some(&soc_recently(1.35, Some(1.33))))
            .expect("an alert")
            .state,
        State::Alert
    );
    let unknown = soc_item(Some(&soc_recently(1.35, None))).expect("an alert");
    assert_eq!(unknown.state, State::Alert);
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let note = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &with_soc(Some(&soc_recently(1.35, Some(1.10)))),
    )
    .notes
    .into_iter()
    .find(|n| n.contains("SoC voltage"))
    .expect("a SoC voltage note");
    assert!(note.contains("above the 1.30 V limit;"), "{note}");
    assert!(note.contains("(peak 1.10 V)"), "{note}");
}

/// Section 15: a summary that cannot be a reading is no data, never an alert or a number in a note.
#[test]
fn an_absurd_soc_summary_is_taken_as_no_data() {
    for v in [f64::NAN, f64::INFINITY, -1.5, 0.0, 1.0e9] {
        assert!(soc_item(Some(&soc(v))).is_none(), "{v}");
        let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
        let item = d2(
            Inv(Some(&s)),
            &PlatformFacts::builtin(),
            today(),
            &with_soc(Some(&soc(v))),
        );
        assert!(
            item.notes
                .iter()
                .any(|n| n == "SoC voltage not recorded yet (Ryzen Master SDK)."),
            "{v}"
        );
    }
    // A finite recent peak is read; a NaN one counts as unknown.
    let nan_recent = soc_item(Some(&soc_recently(1.35, Some(f64::NAN)))).expect("an alert");
    assert_eq!(nan_recent.state, State::Alert);
}

#[test]
fn d2_is_ok_at_the_rated_speed() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "6000 MT/s", 2);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Ok);
}

#[test]
fn d2_never_guesses_an_unknown_part() {
    let s = dimms("ACME-DDR5-FAST", "4800 MT/s", 2);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(item.missing.iter().any(|m| m.contains("decoder tables")));
}

/// 221d: a laptop's mixed Lexar and Samsung DDR4 modules decode as JEDEC parts (3200 and 2666 MT/s), so D2 reads the
/// configured 2400 MT/s as the platform's speed and advises no profile; it reported the part numbers as unknown.
#[test]
fn d2_decodes_jedec_laptop_modules_and_advises_no_profile() {
    let s = snap(&[
        ("cpu.name", "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz"),
        ("cpu.vendor", "GenuineIntel"),
        ("memory.0.part_number", "LD4AS008G-3200ST"),
        ("memory.0.size", "8 GiB"),
        ("memory.0.configured_speed", "2400 MT/s"),
        ("memory.1.part_number", "M471A2K43CB1-CTD"),
        ("memory.1.size", "16 GiB"),
        ("memory.1.configured_speed", "2400 MT/s"),
    ]);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Ok, "{:?}", item.missing);
    assert!(item.missing.is_empty(), "{:?}", item.missing);
    assert_eq!(
        item.summary,
        "Memory runs at 2400 MT/s, below the modules' JEDEC rating of 2666 MT/s; they have no overclocking \
         profile to enable, and a BIOS on Auto usually runs such modules at the processor's official speed."
    );
    for want in [
        "Lexar DDR4-3200 CL22, 8 GB module (JEDEC)",
        "Samsung DDR4-2666 CL19, 16 GB module (JEDEC)",
    ] {
        assert!(
            item.evidence.iter().any(|e| e.value == want),
            "{want}: {:?}",
            item.evidence
        );
    }
    assert!(item.actions.is_empty(), "{:?}", item.actions);
}

#[test]
fn d2_refuses_a_decode_that_contradicts_the_module_size() {
    // 2 x 16 GB kit number on modules SMBIOS reports as 32 GiB.
    let s = dimms("CMK32GX5M2B6000Z30", "4800 MT/s", 2);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::InsufficientEvidence);
}

#[test]
fn d2_with_four_dimms_is_ok_at_the_official_two_per_channel_speed() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "3600 MT/s", 4);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Ok);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("does not advise the modules' rated 6000 MT/s"))
    );
}

#[test]
fn d2_with_four_dimms_below_the_official_speed_targets_that_speed() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "3200 MT/s", 4);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions
            .first()
            .is_some_and(|a| a.starts_with("Set the memory speed to 3600 MT/s"))
    );
    // BC-3135 (item 411): the items that chain to D2 read which step it shows.
    assert_eq!(d2_step(Inv(Some(&s)), &item), Some(D2Step::Speed));
    let mut watched = item.clone();
    d2_after_watch_alert(Inv(Some(&s)), &mut watched);
    assert_eq!(d2_step(Inv(Some(&s)), &watched), Some(D2Step::AfterWatch));
    let two = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let profile = d2(
        Inv(Some(&two)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(profile.state, State::Advised, "{profile:?}");
    assert_eq!(d2_step(Inv(Some(&two)), &profile), Some(D2Step::Profile));
    let mut ok = profile.clone();
    ok.state = State::Ok;
    assert_eq!(d2_step(Inv(Some(&two)), &ok), None);
}

#[test]
fn d2_with_four_dimms_needs_the_official_speed_fact() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "3600 MT/s", 4);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::none(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::InsufficientEvidence);
}

/// 382/T1-05: four modules at 4800 MT/s, above the 9950X3D's official 3600 MT/s with two per channel, were called
/// "the CPU's official speed".
#[test]
fn d2_never_calls_a_speed_above_the_official_one_the_official_speed() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 4);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary
            .contains("above the CPU's official 3600 MT/s with 4 modules"),
        "{}",
        item.summary
    );
}

/// Two modules of `part` (`size` each) in a PC with processor `cpu`, running at `configured`.
fn kit(cpu: &str, part: &str, size: &str, configured: &str) -> Snapshot {
    let mut pairs = vec![("cpu.name".to_owned(), cpu.to_owned())];
    for i in 0..2 {
        for (field, value) in [
            ("part_number", part),
            ("size", size),
            ("configured_speed", configured),
        ] {
            pairs.push((format!("memory.{i}.{field}"), value.to_owned()));
        }
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    snap(&refs)
}

/// Item 450 (review 447, B-01): an EXPO-only kit on an Intel PC, whose board most likely offers XMP only, gets the
/// hand-set speed step with a note that the kit's profile is AMD's (D2 said "Enable the EXPO profile" under the title
/// "Memory profile (XMP)"); an AMD PC keeps the EXPO step.
#[test]
fn d2_sets_an_expo_only_kits_speed_by_hand_on_intel() {
    let run = |cpu: &str| {
        let s = kit(cpu, "F5-6000J3040G32GX2-FX5", "32 GiB", "4800 MT/s");
        let item = d2(
            Inv(Some(&s)),
            &PlatformFacts::builtin(),
            today(),
            &Telemetry::default(),
        );
        let step = d2_step(Inv(Some(&s)), &item);
        (item, step)
    };
    let (intel, step) = run("13th Gen Intel(R) Core(TM) i9-13900K");
    assert_eq!(intel.state, State::Advised, "{}", intel.summary);
    let first = intel
        .actions
        .first()
        .map(String::as_str)
        .unwrap_or_default();
    assert!(
        first.starts_with(
            "Set the memory speed by hand to 6000 MT/s in the BIOS (the kit's rated speed), with the timings and \
             voltage on Auto, rather than enabling a profile."
        ),
        "{first}"
    );
    assert_eq!(step, Some(D2Step::Speed));
    assert!(
        intel
            .notes
            .iter()
            .any(|n| n.starts_with("The kit's rated profile is EXPO, AMD's format")),
        "{:?}",
        intel.notes
    );
    let (amd, step) = run("AMD Ryzen 7 7700X 8-Core Processor");
    assert!(
        amd.actions
            .first()
            .is_some_and(|a| a.starts_with("Enable the EXPO profile")),
        "{:?}",
        amd.actions
    );
    assert_eq!(step, Some(D2Step::Profile));
    assert!(amd.notes.iter().all(|n| !n.contains("AMD's format")));
}

/// 382/T1-07: the step to check that the memory controller runs at the memory clock (1:1) was given at any speed;
/// on AM5 above 6000 MT/s the BIOS runs it at half the memory clock on purpose.
#[test]
fn d2_asks_for_a_1_to_1_memory_controller_clock_only_up_to_6000_mts_on_am5() {
    let steps = |part: &str| {
        d2(
            Inv(Some(&kit(
                "AMD Ryzen 7 7700X 8-Core Processor",
                part,
                "16 GiB",
                "4800 MT/s",
            ))),
            &PlatformFacts::builtin(),
            today(),
            &Telemetry::default(),
        )
        .actions
    };
    let check_1_to_1 = |a: &String| {
        a.starts_with("Confirm in the BIOS that the memory controller")
            || a.starts_with("Check in the BIOS that the memory controller")
    };
    let fast = steps("F5-7200J3445G16GX2-TZ5RK");
    assert!(
        !fast.iter().any(check_1_to_1) && fast.iter().any(|a| a.contains("(UCLK) on Auto")),
        "{fast:?}"
    );
    let sweet = steps("F5-6000J3038F16GX2-TZ5N");
    assert!(sweet.iter().any(check_1_to_1), "{sweet:?}");
}

/// 382/T1-08: WHEA-Logger event 17 is a corrected PCI Express error, not a memory error; the step told the user to
/// roll the memory back on it.
#[test]
fn d2_does_not_name_a_pci_express_error_as_a_reason_to_roll_back() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let step = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    )
    .actions
    .last()
    .cloned()
    .unwrap_or_default();
    assert!(
        step.contains("WHEA-Logger events 18, 19 or 47") && !step.contains("17"),
        "{step}"
    );
}

/// The modules per channel as D2 names them: four without slot labels are two per channel, three are two on one
/// channel, and so are three whose bank locators name channels A, A and B.
#[test]
fn d2_names_the_modules_per_channel_from_the_count_and_the_channels() {
    let official = |s: &Snapshot| {
        d2(
            Inv(Some(s)),
            &PlatformFacts::builtin(),
            today(),
            &Telemetry::default(),
        )
        .evidence
        .into_iter()
        .map(|e| e.value)
        .find(|v| v.contains(" MT/s with "))
        .unwrap_or_default()
    };
    let part = "F5-6000J3040G32GX2-FX5";
    let four = official(&dimms(part, "3600 MT/s", 4));
    assert!(four.contains("with 4 modules, two per channel"), "{four}");
    let three = official(&dimms(part, "3600 MT/s", 3));
    assert!(
        three.contains("with 3 modules, two on one channel"),
        "{three}"
    );
    let mut pairs: Vec<(String, String)> = dimms(part, "3600 MT/s", 3)
        .items()
        .iter()
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect();
    for (i, bank) in ["P0 CHANNEL A", "P0 CHANNEL A", "P0 CHANNEL B"]
        .iter()
        .enumerate()
    {
        pairs.push((format!("memory.{i}.bank"), (*bank).to_owned()));
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let banks = official(&snap(&refs));
    assert!(
        banks.contains("with 3 modules, two on one channel"),
        "{banks}"
    );
}

/// D2 at its bounds: modules rated at exactly the official speed are no overclock and roll back to JEDEC only; a kit
/// with EXPO and XMP is named by the profile of the processor's vendor; a module listed with its part number alone
/// leaves the speed unknown; the ceiling names language models only for a user who runs them.
#[test]
fn d2_holds_on_its_bounds_and_names_what_applies() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let mut at_rating = PlatformFacts::builtin();
    for f in &mut at_rating.memory {
        f.value.one_dimm_per_channel_mts = 6000;
    }
    let item = d2(Inv(Some(&s)), &at_rating, today(), &Telemetry::default());
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.notes
            .iter()
            .all(|n| !n.contains("above the CPU's official")),
        "{:?}",
        item.notes
    );
    assert!(
        item.actions
            .iter()
            .any(|a| a.ends_with("roll back to JEDEC (profile disabled).")),
        "{:?}",
        item.actions
    );
    let both = |cpu: &str| {
        d2(
            Inv(Some(&kit(cpu, "CP2K16G60C36U5B", "16 GiB", "4800 MT/s"))),
            &PlatformFacts::builtin(),
            today(),
            &Telemetry::default(),
        )
        .actions
        .join("\n")
    };
    let amd = both("AMD Ryzen 7 7700X 8-Core Processor");
    assert!(amd.contains("the EXPO profile"), "{amd}");
    let intel = both("13th Gen Intel(R) Core(TM) i9-13900K");
    assert!(intel.contains("the XMP profile"), "{intel}");
    let mut pairs: Vec<(String, String)> = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2)
        .items()
        .iter()
        .filter(|i| i.key != "memory.1.configured_speed")
        .map(|i| (i.key.clone(), i.value.clone()))
        .collect();
    pairs.sort();
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let half = d2(
        Inv(Some(&snap(&refs))),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    assert_eq!(
        half.summary,
        "The rated memory profile or the configured speed is not known."
    );
    let ceiling = |ai_seconds: u64| {
        let t = Telemetry {
            workload_use: Some(crate::advice::inputs::WorkloadUse {
                ai_seconds,
                labelled_days: 7,
                ..crate::advice::inputs::WorkloadUse::default()
            }),
            ..Telemetry::default()
        };
        d2(Inv(Some(&s)), &PlatformFacts::builtin(), today(), &t)
            .ceiling
            .unwrap_or_default()
    };
    assert!(!ceiling(0).contains("language models"), "{}", ceiling(0));
    assert!(ceiling(600).contains("language models"), "{}", ceiling(600));
}

/// D2 on an AMD processor the CPU table does not list, with an EXPO kit: AM5 is assumed and the SoC voltage is
/// stated; the SoC item says when the excess never lasted 10 s in a row.
#[test]
fn d2_takes_an_unlisted_amd_processor_with_an_expo_kit_for_am5() {
    let s = kit(
        "AMD Ryzen 9 9999X Engineering Sample",
        "F5-6000J3040G32GX2-FX5",
        "32 GiB",
        "4800 MT/s",
    );
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &with_soc(Some(&soc(1.1))),
    );
    assert!(
        item.notes.iter().any(|n| n.contains("SoC voltage")),
        "{:?}",
        item.notes
    );
    let brief = SocVoltageSummary {
        sustained_minutes: 0,
        ..soc(1.35)
    };
    let alert = soc_item(Some(&brief)).expect("an alert");
    let text = format!("{} {}", alert.summary, alert.notes.join(" "));
    assert!(
        text.contains("but never for 10 s or more in a row"),
        "{text}"
    );
}

/// 382/T1-09 (BC-3080): the 1.30 V SoC limit is AMD's AM5 guidance; an AM4 card stated a peak against it and pointed
/// to an item that AM4 never shows.
#[test]
fn d2_states_the_soc_voltage_limit_only_on_am5() {
    let s = kit(
        "AMD Ryzen 7 5800X3D 8-Core Processor",
        "F4-3600C16D-32GTZNC",
        "16 GiB",
        "2133 MT/s",
    );
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &with_soc(Some(&soc(1.1))),
    );
    assert_eq!(item.state, State::Advised);
    assert!(
        !item.notes.iter().any(|n| n.contains("SoC voltage")),
        "{:?}",
        item.notes
    );
}

/// On AM4 the memory controller step keeps its 1:1 check up to 3600 MT/s and leaves the clocks on Auto above it.
#[test]
fn d2_on_am4_checks_the_1_to_1_clock_up_to_3600_mts() {
    let steps = |part: &str| {
        d2(
            Inv(Some(&kit(
                "AMD Ryzen 7 5800X3D 8-Core Processor",
                part,
                "16 GiB",
                "2133 MT/s",
            ))),
            &PlatformFacts::builtin(),
            today(),
            &Telemetry::default(),
        )
        .actions
        .join("\n")
    };
    let at_3600 = steps("F4-3600C16D-32GTZNC");
    assert!(
        at_3600.contains("Check in the BIOS that the memory controller runs at the memory clock"),
        "{at_3600}"
    );
    let at_4000 = steps("F4-4000C18D-32GTZR");
    assert!(
        at_4000.contains(
            "At 4000 MT/s, leave the memory controller and Infinity Fabric clocks on Auto"
        ),
        "{at_4000}"
    );
}

/// REL-F14 (BC-3138), follow-the-advice: at the rated speed the SoC voltage stayed above the limit, and the SoC voltage
/// item says to set the memory to JEDEC; once that is done (4800 MT/s, the last day back within the limit), D2 advises
/// the profile again, and its step states the limit instead of undoing the item's step blindly. Seen failing before the
/// fix: the step was "Enable the EXPO profile in the BIOS. The first boot ...", the excess only in a note.
#[test]
fn d2_after_the_soc_alert_states_the_soc_limit_in_its_profile_step() {
    let facts = PlatformFacts::builtin();
    let at = |configured: &str| dimms("F5-6000J3040G32GX2-FX5", configured, 2);
    let excess = soc(1.35);
    let rated = at("6000 MT/s");
    let alert = soc_alert(Inv(Some(&rated)), Some(&excess), None).expect("the alert");
    assert_eq!(alert.state, State::Alert);
    assert!(
        alert
            .actions
            .iter()
            .any(|a| a.contains("set the memory to JEDEC")),
        "{:?}",
        alert.actions
    );
    assert_eq!(
        d2(Inv(Some(&rated)), &facts, today(), &with_soc(Some(&excess))).state,
        State::Ok
    );
    // The item's step followed: JEDEC, and the last day within the limit (the item is information now).
    let jedec = at("4800 MT/s");
    let back = soc_recently(1.35, Some(1.10));
    assert_eq!(
        soc_alert(Inv(Some(&jedec)), Some(&back), None).map(|i| i.state),
        Some(State::Ok)
    );
    let after = d2(Inv(Some(&jedec)), &facts, today(), &with_soc(Some(&back)));
    assert_eq!(after.state, State::Advised);
    let step = after.actions.first().cloned().unwrap_or_default();
    assert!(
        step.starts_with("Enable the EXPO profile in the BIOS.")
            && step.ends_with(
                " Keep the SoC voltage at or below 1.30 V, the limit of AMD's AM5 guidance: it reached 1.35 V on \
                 2026-09-24 (see the SoC voltage item), so after this change check it in the BIOS and lower it by \
                 hand if it is higher."
            ),
        "{step}"
    );
    // A stability-watch alert replaces the step and keeps the limit.
    let mut watched = after.clone();
    d2_after_watch_alert(Inv(Some(&jedec)), &mut watched);
    let replaced = watched.actions.first().cloned().unwrap_or_default();
    assert!(
        replaced.starts_with("The stability watch logged System-log errors")
            && replaced.contains(" Keep the SoC voltage at or below 1.30 V"),
        "{replaced}"
    );
    // Without a sustained excess (never above, or a brief reading) the step is the profile alone.
    let brief = SocVoltageSummary {
        sustained_minutes: 0,
        ..back
    };
    for s in [soc(1.03), brief] {
        let item = d2(Inv(Some(&jedec)), &facts, today(), &with_soc(Some(&s)));
        assert!(
            item.actions
                .iter()
                .all(|a| !a.contains("Keep the SoC voltage")),
            "{:?}",
            item.actions
        );
    }
}

/// REL-F27 (BC-3140): a step that runs the memory beyond the processor's specification (a memory profile, or a speed
/// by hand above the official one) says what the processor's maker states about the warranty, per vendor; the step
/// to the CPU's official speed has no such sentence. Seen failing before the fix: no D2 text named the warranty, while
/// X.power's PBO note did.
#[test]
fn d2_states_the_warranty_where_its_step_runs_the_memory_beyond_the_specification() {
    let facts = PlatformFacts::builtin();
    let first = |s: &Snapshot| {
        d2(Inv(Some(s)), &facts, today(), &Telemetry::default())
            .actions
            .first()
            .cloned()
            .unwrap_or_default()
    };
    let amd = first(&dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2));
    assert!(
        amd.ends_with(
            " AMD's warranty does not cover a processor run beyond its specifications, which a memory profile can \
             do, even through AMD's own settings."
        ),
        "{amd}"
    );
    let intel = first(&kit(
        "13th Gen Intel(R) Core(TM) i9-13900K",
        "F5-6400J3239G32GX2-TZ5RK",
        "32 GiB",
        "4800 MT/s",
    ));
    assert!(
        intel.ends_with(
            " Intel's processor warranty may not cover a frequency or voltage set beyond Intel's specifications, \
             which a memory profile can do."
        ),
        "{intel}"
    );
    // Four modules (two per channel) target the CPU's official speed: within the specification, no sentence.
    let official = first(&dimms("F5-6000J3040G32GX2-FX5", "3200 MT/s", 4));
    assert!(
        official.starts_with("Set the memory speed to") && !official.contains("warranty"),
        "{official}"
    );
}

// --- D3 ---

fn gpus(dgpu_bar: &str, dgpu_state: &str) -> Snapshot {
    snap(&[
        ("gpu.count", "2"),
        ("gpu.0.device", "1002:13C0"),
        ("gpu.0.vram", "2021.8 MiB"),
        ("gpu.0.bar_max", "256 MiB"),
        ("gpu.0.resizable_bar", "off"),
        ("gpu.1.device", "1002:7550"),
        ("gpu.1.vram", "16188.5 MiB"),
        ("gpu.1.bar_max", dgpu_bar),
        ("gpu.1.resizable_bar", dgpu_state),
    ])
}

#[test]
fn d3_is_ok_when_the_discrete_bar_maps_the_vram_and_ignores_the_integrated_gpu() {
    let s = gpus("16 GiB", "on");
    let item = d3(Inv(Some(&s)), &[]);
    assert_eq!(item.state, State::Ok);
    assert!(!keys(&item).contains(&"gpu.0.resizable_bar"));
}

#[test]
fn d3_advises_re_size_bar_for_a_256_mib_discrete_bar() {
    let s = gpus("256 MiB", "off");
    let item = d3(Inv(Some(&s)), &[]);
    assert_eq!(item.state, State::Advised);
    assert!(keys(&item).contains(&"gpu.1.resizable_bar"));
}

#[test]
fn d3_treats_an_unknown_state_with_a_256_mib_bar_as_off() {
    let s = gpus("256 MiB", "unknown");
    assert_eq!(d3(Inv(Some(&s)), &[]).state, State::Advised);
}

#[test]
fn d3_uses_the_explicit_kind_when_the_inventory_has_it() {
    let s = snap(&[
        ("gpu.0.kind", "integrated"),
        ("gpu.0.bar_max", "256 MiB"),
        ("gpu.0.resizable_bar", "off"),
        ("gpu.0.vram", "8 GiB"),
    ]);
    let item = d3(Inv(Some(&s)), &[]);
    assert_eq!(item.state, State::NotApplicable);
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
}

/// [`gpus`] with the Resizable BAR off, the adapters' names and `extra` keys.
fn named_gpus(extra: &[(&str, &str)]) -> Snapshot {
    let mut pairs = vec![
        ("gpu.count", "2"),
        ("gpu.0.device", "1002:13C0"),
        ("gpu.0.name", "AMD Radeon(TM) Graphics"),
        ("gpu.0.vram", "2021.8 MiB"),
        ("gpu.0.bar_max", "256 MiB"),
        ("gpu.0.resizable_bar", "off"),
        ("gpu.1.device", "1002:7550"),
        ("gpu.1.name", "AMD Radeon RX 9070 XT"),
        ("gpu.1.vram", "16 GiB"),
        ("gpu.1.bar_max", "256 MiB"),
        ("gpu.1.resizable_bar", "off"),
    ];
    pairs.extend_from_slice(extra);
    snap(&pairs)
}

/// 382/T1-31, 382/T1-32: the adapters were named "GPU 1" and "GPU 0 (1002:13C0)", indices and ids the user does not see,
/// and the summary gave neither the BAR size nor the graphics memory it should map.
#[test]
fn d3_names_the_adapters_and_the_part_of_the_graphics_memory_the_processor_reaches() {
    let item = d3(Inv(Some(&named_gpus(&[]))), &[]);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.summary.contains("the AMD Radeon RX 9070 XT")
            && item.summary.contains("256 MiB of its 16.0 GiB"),
        "{}",
        item.summary
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("The graphics adapter AMD Radeon(TM) Graphics is not evaluated")),
        "{:?}",
        item.notes
    );
}

/// REL-F13 (BC-3137): Intel states that Resizable BAR must be on for optimal performance in all applications with its
/// Arc cards (support articles 000091128 and 000092416), so with an Arc card D3 gives no step that turns it off again;
/// with another card the way back stays. Seen failing before the fix: the last step said "If a game runs worse with it,
/// turn Re-Size BAR off again" on an Intel Arc card too.
#[test]
fn d3_gives_no_step_that_turns_re_size_bar_off_again_on_intel_arc() {
    let arc = snap(&[
        ("gpu.count", "2"),
        ("gpu.0.device", "8086:A780"),
        ("gpu.0.kind", "integrated"),
        ("gpu.0.vram", "128 MiB"),
        ("gpu.1.device", "8086:56A0"),
        ("gpu.1.kind", "discrete"),
        ("gpu.1.name", "Intel(R) Arc(TM) A770 Graphics"),
        ("gpu.1.vram", "16 GiB"),
        ("gpu.1.bar_max", "256 MiB"),
        ("gpu.1.resizable_bar", "off"),
    ]);
    let item = d3(Inv(Some(&arc)), &[]);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions.iter().all(|a| !a.contains("off again")),
        "{:?}",
        item.actions
    );
    assert_eq!(
        item.actions.last().map(String::as_str),
        Some(
            "Perfy checks the BAR size after the reboot. Leave Re-Size BAR on: Intel states that it must be on for \
             optimal performance in all applications with its Arc graphics cards."
        )
    );
    let radeon = d3(Inv(Some(&named_gpus(&[]))), &[]);
    assert!(
        radeon.actions.last().is_some_and(|a| a
            .ends_with("If a game runs worse with it, turn Re-Size BAR off again in the BIOS.")),
        "{:?}",
        radeon.actions
    );
}

/// 382/T1-10: converting the system disk with MBR2GPT needs BitLocker suspended, and BitLocker's protectors made
/// again after the switch to UEFI; the step did not say so.
#[test]
fn d3_names_bitlocker_in_the_mbr2gpt_step_unless_the_system_drive_is_known_unprotected() {
    let step = |extra: &[(&str, &str)]| {
        d3(Inv(Some(&named_gpus(extra))), &[])
            .actions
            .into_iter()
            .find(|a| a.contains("mbr2gpt"))
            .unwrap_or_default()
    };
    assert!(
        step(&[]).contains("If BitLocker protects the system drive"),
        "{}",
        step(&[])
    );
    let on = step(&[("bitlocker.c", "on")]);
    assert!(
        on.contains("BitLocker protects the system drive: keep its recovery key"),
        "{on}"
    );
    // Item 460: a system volume the agent could not read is not known, not unprotected.
    let not_known = step(&[("bitlocker.c", "not known")]);
    assert!(
        not_known.contains("If BitLocker protects the system drive"),
        "{not_known}"
    );
    let off = step(&[("bitlocker.c", "off")]);
    assert!(!off.contains("BitLocker"), "{off}");
}

#[test]
fn d3_without_a_large_adapter_finds_no_discrete_gpu() {
    let s = snap(&[
        ("gpu.0.vram", "512 MiB"),
        ("gpu.0.bar_max", "256 MiB"),
        ("gpu.0.resizable_bar", "off"),
    ]);
    assert_eq!(d3(Inv(Some(&s)), &[]).state, State::NotApplicable);
}

/// Telemetry with only a SoC voltage summary.
fn with_soc(soc: Option<&SocVoltageSummary>) -> Telemetry {
    Telemetry {
        soc_voltage: soc.cloned(),
        ..Telemetry::default()
    }
}

// --- D4 ---

fn memory(commit_peak: u64, high_seconds: u64, pressure_seconds: u64) -> Telemetry {
    Telemetry {
        memory: Some(MemorySummary {
            from: Timestamp::from_secs(NOW - 7 * 86_400),
            to: Timestamp::from_secs(NOW),
            seconds: 7 * 86_400,
            ram_bytes: 66_090_000_000,
            commit_peak_bytes: commit_peak,
            commit_limit_at_peak_bytes: 82_250_000_000,
            commit_high_seconds: high_seconds,
            commit_high_not_checked: 0,
            peak_days: 1,
            peak_days_not_checked: 0,
            peak_seconds_unreadable: 0,
            peak_holder: None,
            stress: None,
            available_min_bytes: Some(18_900_000_000),
            physical_pressure_seconds: pressure_seconds,
            pagefile_usage_peak: Some(0.03),
            detail: recurring(high_seconds, pressure_seconds),
        }),
        ..Telemetry::default()
    }
}

/// 245: `high` seconds of commit pressure as one episode on each of the 3 days before NOW, at an unchanged limit
/// (Windows did not enlarge the page file: D4 may advise); `low` seconds below 10 % available on 2 of those days.
fn recurring(high: u64, low: u64) -> CommitDetail {
    let day = |n: i64| Date::of(Timestamp::from_secs(NOW - n * 86_400));
    let start = |n: i64| Timestamp::from_secs(NOW - n * 86_400 - 3_600);
    let per_day = high / 3;
    CommitDetail {
        high_days: (1..=3).rev().map(|n| (day(n), per_day)).collect(),
        episodes: EpisodeStats::of(&[
            (start(3), per_day),
            (start(2), per_day),
            (start(1), per_day),
        ]),
        flat_at_limit_seconds: per_day,
        limit_high_max_bytes: 82_250_000_000,
        low_available_days: if low > 0 {
            vec![(day(2), low / 2), (day(1), low / 2)]
        } else {
            Vec::new()
        },
        low_available: if low > 0 {
            EpisodeStats::of(&[(start(2), low / 2), (start(1), low / 2)])
        } else {
            EpisodeStats::default()
        },
        ..CommitDetail::default()
    }
}

fn pagefile(mode: &str, config: &str) -> Snapshot {
    snap(&[
        ("pagefile.mode", mode),
        ("pagefile.config", config),
        ("wsl.config", "absent"),
    ])
}

#[test]
fn d4_advises_a_fixed_pagefile_sized_from_the_commit_peak() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let item = d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 0));
    assert_eq!(item.state, State::Advised);
    // REL-F01: 81.94 GB / 0.85 - 66.09 GB = 30.31 GB = 28.23 GiB, rounded up to 29 GiB (LUI-61: GiB first, then the
    // MiB value of the Windows dialog with grouped digits); 1.25 x (81.94 - 66.09) GB gave 19 GiB, which left the
    // typical peak at 94.7 % of the limit.
    assert!(
        item.actions.iter().any(|a| a
            .contains("initial at least 29 GiB, maximum at least 58 GiB")
            && a.contains("enter 29696 as the initial size and 59392 as the maximum (the dialog counts in MB)")),
        "{:?}",
        item.actions
    );
    assert!(
        item.summary
            .contains("(peak 76.3 GiB; the limit is the 61.6 GiB of RAM plus the page file)"),
        "{}",
        item.summary
    );
    assert!(item.actions.iter().any(|a| a.contains(".wslconfig")));
    assert!(
        item.notes
            .iter()
            .any(|n| n == "More RAM: not advised for this, since the RAM was not found short.")
    );
}

/// H1-15 (BC-1013): without an available-memory sample D4 says it was not measured, never "commit-only pressure".
#[test]
fn d4_without_available_memory_does_not_claim_commit_only_pressure() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let mut t = memory(81_940_000_000, 3_600, 0);
    if let Some(m) = t.memory.as_mut() {
        m.available_min_bytes = None;
    }
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.summary.contains("was not measured"),
        "{}",
        item.summary
    );
    assert!(
        !item.summary.contains("stayed available"),
        "{}",
        item.summary
    );
    assert!(
        item.notes
            .iter()
            .all(|n| !n.starts_with("More RAM: not advised")),
        "{:?}",
        item.notes
    );
}

/// H1-22, H1-07 (BC-1011): D4 names WSL only for a user who runs it, as a condition when the labels were not read,
/// and advises no lower WSL cap while the VM already runs at its cap. 245 (DEC-206): AI seconds elsewhere in the
/// window do not name local models (`d4_names_local_models_only_when_its_cause_does`).
#[test]
fn d4_names_wsl_only_when_it_ran() {
    use crate::advice::inputs::WorkloadUse;
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let with = |u: Option<WorkloadUse>| {
        let mut t = memory(81_940_000_000, 3_600, 0);
        t.workload_use = u;
        d4(Inv(Some(&s)), &t)
    };
    let none = with(Some(WorkloadUse::default()));
    assert_eq!(
        none.actions.len(),
        1,
        "the page file only: {:?}",
        none.actions
    );
    let unknown = with(None);
    assert!(
        unknown
            .actions
            .iter()
            .any(|a| a.starts_with("If you use WSL2: without a %USERPROFILE%\\.wslconfig file")),
        "{:?}",
        unknown.actions
    );
    let ran = with(Some(WorkloadUse {
        ai_seconds: 600,
        vm_seconds: 600,
        vm_at_cap_seconds: 0,
        game_seconds: 0,
        labelled_days: 7,
        labelled_seconds: 3600,
    }));
    assert!(
        ran.actions
            .iter()
            .any(|a| a.starts_with("A WSL2 or Hyper-V virtual machine ran in the last 30 days")),
        "{:?}",
        ran.actions
    );
    assert!(
        ran.actions.iter().all(|a| !a.contains("unload")),
        "AI seconds outside the high seconds name no model: {:?}",
        ran.actions
    );
    let at_cap = with(Some(WorkloadUse {
        ai_seconds: 0,
        vm_seconds: 600,
        vm_at_cap_seconds: 120,
        game_seconds: 0,
        labelled_days: 7,
        labelled_seconds: 3600,
    }));
    assert!(
        at_cap.actions.iter().all(|a| !a.contains(".wslconfig")),
        "{:?}",
        at_cap.actions
    );
    // BC-3135 (item 411): X.memory waits only for a step that frees memory, not for the page file's.
    assert!(!d4_frees_memory(&none) && !d4_frees_memory(&at_cap));
    assert!(d4_frees_memory(&ran) && d4_frees_memory(&unknown));
    // Item 387 (T4-09, BC-3118): the tag adds up every virtual machine's memory at any time of the labels' window;
    // the note names neither WSL alone nor a compiling item that may not exist. Item 410 (BC-3156): half of the RAM is
    // WSL's cap only while .wslconfig sets no other, which Perfy does not read; the note no longer calls it the default
    // cap in force (seen failing before the change: "WSL's default memory cap").
    assert!(
        at_cap.notes.iter().any(|n| n
            == "Virtual machines held about half of the RAM together for 2 min in the last 30 days: half of the RAM \
                is WSL's memory cap unless .wslconfig sets another, so no lower WSL cap is advised."),
        "{:?}",
        at_cap.notes
    );
}

/// Item 410 (BC-3171): D4 with no step that applies (no page file up to the size of the RAM clears the trigger, or the
/// custom page file already has the size that would, and neither a WSL cap nor unloading models applies) is
/// information written for that case: its summary says why there is no step, and the recurrence note no longer reads
/// "Advised". Seen failing before the change: advised with no step, left to the generic fallback of `evaluate`.
#[test]
fn d4_without_a_step_that_applies_is_information_that_says_why() {
    let no_wsl = |mode: &str, config: &str| {
        snap(&[
            ("pagefile.mode", mode),
            ("pagefile.config", config),
            ("wsl.config", "sha256:00"),
        ])
    };
    let cases = [
        (
            no_wsl("automatic", "?:\\pagefile.sys"),
            pressure(32 * GIB_B, gib(56.0)),
            "Perfy gives no step for this: no page file up to the size of the RAM would clear it (see the notes).",
        ),
        (
            no_wsl("custom", "C:\\pagefile.sys 29696 59392"),
            memory(81_940_000_000, 3_600, 0),
            "Perfy gives no step for this: the custom page file already has the size that would clear it (see the \
             notes).",
        ),
    ];
    for (inv, t, why) in cases {
        let item = d4(Inv(Some(&inv)), &t);
        assert!(item.actions.is_empty(), "{:?}", item.actions);
        assert_eq!(
            (item.state, item.severity),
            (State::Ok, Severity::Info),
            "{}",
            item.summary
        );
        assert!(item.summary.ends_with(why), "{}", item.summary);
        assert!(
            item.notes
                .iter()
                .any(|n| n.starts_with("Recurrence: the charge"))
                && item.notes.iter().all(|n| !n.starts_with("Advised")),
            "{:?}",
            item.notes
        );
        let words: Vec<String> = item
            .user_texts()
            .iter()
            .flat_map(|t| crate::advice::words::problems(t))
            .collect();
        assert_eq!(words, Vec::<String>::new());
    }
    // With a WSL step that applies, the item stays advised with it.
    let with_wsl = d4(
        Inv(Some(&pagefile("automatic", "?:\\pagefile.sys"))),
        &pressure(32 * GIB_B, gib(56.0)),
    );
    assert_eq!(with_wsl.state, State::Advised);
    assert!(!with_wsl.actions.is_empty());
}

/// H1-08 (BC-1013): the 14-day watch is promised only while Perfy reads the System log; otherwise the step names the
/// events to look for in Event Viewer.
#[test]
fn d2_promises_the_stability_watch_only_when_the_system_log_is_read() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let last = |t: &Telemetry| {
        d2(Inv(Some(&s)), &PlatformFacts::builtin(), today(), t)
            .actions
            .last()
            .cloned()
            .unwrap_or_default()
    };
    let unread = last(&Telemetry::default());
    assert!(
        unread.starts_with("Perfy cannot read the System log yet")
            && unread.contains("WHEA-Logger"),
        "{unread}"
    );
    let read = last(&Telemetry {
        system_log: Some(quiet_log()),
        ..Telemetry::default()
    });
    assert!(
        read.starts_with("Perfy then watches the System log"),
        "{read}"
    );
}

/// D-09: D2's step names the events the stability watch counts, whether Perfy reads the System log or the user
/// checks Event Viewer; "on any memory or crash error" did not say which, and WHEA-Logger 17 no longer counts.
#[test]
fn d2_steps_name_the_events_the_stability_watch_counts() {
    use crate::advice::inputs::{SystemEvent, WATCHED_EVENTS};
    const EVENTS: &str = "WHEA-Logger events 18, 19 or 47, Kernel-Power 41 or BugCheck 1001";
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    for log in [None, Some(quiet_log())] {
        let t = Telemetry {
            system_log: log,
            ..Telemetry::default()
        };
        let item = d2(Inv(Some(&s)), &PlatformFacts::builtin(), today(), &t);
        let step = item.actions.last().cloned().unwrap_or_default();
        assert!(
            step.contains(EVENTS) && !step.contains("any memory or crash error"),
            "{step}"
        );
    }
    let watched: Vec<(&str, u16)> = WATCHED_EVENTS
        .iter()
        .map(|k| (k.source(), k.event_id()))
        .collect();
    assert_eq!(
        watched,
        [
            ("WHEA-Logger", 18),
            ("WHEA-Logger", 19),
            ("WHEA-Logger", 47),
            ("Kernel-Power", 41),
            ("BugCheck", 1001)
        ]
    );
    assert_eq!(
        SystemEvent::classify("Microsoft-Windows-WHEA-Logger", 17),
        None
    );
}

/// The System log read over the 30 days before the fixtures' day, without an event (G-01).
fn quiet_log() -> crate::advice::inputs::SystemLog {
    let to = perfy_model::time::Timestamp::from_secs(1_791_115_200);
    crate::advice::inputs::SystemLog {
        from: perfy_model::time::Timestamp::from_micros(to.micros() - 30 * 86_400_000_000),
        to,
        days: Vec::new(),
    }
}

/// The MiB a D4 step says to enter before `marker` (" as the initial size", " as the maximum").
fn step_mib(step: &str, marker: &str) -> Option<u64> {
    step.split(marker).next()?.rsplit(' ').next()?.parse().ok()
}

/// D4's size step followed: a custom page file of the sizes the step gives (read from its text), and the memory
/// summary Windows then gives at the same typical peak, a commit limit of the RAM plus the initial size.
fn follow_d4_size_step(item: &Item, t: &Telemetry) -> Option<(Snapshot, Telemetry)> {
    let step = item
        .actions
        .iter()
        .find(|a| a.contains(" as the initial size"))?;
    let initial = step_mib(step, " as the initial size")?;
    let maximum = step_mib(step, " as the maximum")?;
    let inv = pagefile("custom", &format!("C:\\pagefile.sys {initial} {maximum}"));
    let mut after = t.clone();
    let m = after.memory.as_mut()?;
    let limit = m.ram_bytes.saturating_add(initial.saturating_mul(1 << 20));
    m.commit_limit_at_peak_bytes = limit;
    m.detail.limit_high_max_bytes = limit;
    Some((inv, after))
}

/// Recurring pressure at a typical peak of `peak` with `ram` bytes of RAM, on 3 days at an unchanged limit (D4 may
/// advise): the limit at the peak is the RAM, or the peak at 95 % of it when the peak is above the RAM.
fn pressure(ram: u64, peak: u64) -> Telemetry {
    memory_with(|m| {
        m.ram_bytes = ram;
        m.commit_peak_bytes = peak;
        m.commit_limit_at_peak_bytes = ram.max((peak as f64 / 0.95) as u64);
        m.detail.limit_high_max_bytes = m.commit_limit_at_peak_bytes;
        m.available_min_bytes = Some(ram / 4);
    })
}

/// REL-F01 (BC-3134), follow-the-advice: D4's size step, once followed (the custom sizes it gives in the inventory and
/// the commit limit they give in the telemetry), clears the 90 % trigger whenever the typical peak is at most 1.7 times
/// the RAM, whatever the RAM (whole GiB or not) and the page file mode before. Seen failing before the fix: the
/// 1.25 × (peak − RAM) size left the typical peak at 90 % or more of the new limit (94.7 % for 81.94 GB with 66.09 GB
/// of RAM), and D4 stayed advised with the note that the custom page file was large enough.
#[test]
fn d4_clears_once_its_size_is_set_whenever_the_peak_is_at_most_1_7_times_the_ram() {
    perfy_testkit::check("d4 size step clears the trigger", 400, |rng, _| {
        // 4 GiB to 256 GiB of RAM in 4 KiB pages, a typical peak from 0.9 to 1.7 times it.
        let ram = (4 * GIB_B + rng.below(252 * GIB_B)) / 4096 * 4096;
        let off = rng.chance(0.2);
        let k = if off {
            // With the page file off the limit is the RAM, so the peak is at most the RAM.
            0.9 + 0.1 * rng.unit_f64()
        } else {
            0.9 + 0.8 * rng.unit_f64()
        };
        let peak = (ram as f64 * k) as u64;
        let t = pressure(ram, peak);
        let s = match (off, rng.below(3)) {
            (true, _) => snap(&[("pagefile.mode", "none"), ("wsl.config", "absent")]),
            (false, 0) => pagefile("automatic", "?:\\pagefile.sys"),
            (false, 1) => pagefile("system managed", "C:\\pagefile.sys 0 0"),
            (false, _) => pagefile("custom", "C:\\pagefile.sys 2048 4096"),
        };
        let before = d4(Inv(Some(&s)), &t);
        if before.state != State::Advised || before.severity != Severity::Warning {
            return Err(format!("not advised before: {}", before.summary));
        }
        let Some((inv, after_t)) = follow_d4_size_step(&before, &t) else {
            return Err(format!(
                "no size step: {:?} {:?}",
                before.actions, before.notes
            ));
        };
        let after = d4(Inv(Some(&inv)), &after_t);
        let limit = after_t
            .memory
            .as_ref()
            .map_or(1, |m| m.commit_limit_at_peak_bytes);
        if peak as f64 > 0.85 * limit as f64 + 1.0 {
            return Err(format!(
                "the size leaves the peak above 85 %: {peak} of {limit}"
            ));
        }
        if after.state == State::Advised
            || after
                .actions
                .iter()
                .any(|a| a.contains(" as the initial size"))
        {
            return Err(format!(
                "ram {ram}, peak {peak}: still advised after the step: {} {:?}",
                after.summary, after.actions
            ));
        }
        Ok(())
    });
}

/// REL-F01: the page file off is a Warning with its step, and the step, followed, clears the trigger (C-17: the step is
/// right there, so the branch is not demoted).
#[test]
fn d4_with_the_page_file_off_is_a_warning_whose_step_clears_it() {
    let t = pressure(32 * GIB_B, 31 * GIB_B);
    let off = snap(&[("pagefile.mode", "none"), ("wsl.config", "absent")]);
    let before = d4(Inv(Some(&off)), &t);
    assert_eq!(
        (before.state, before.severity),
        (State::Advised, Severity::Warning)
    );
    assert!(
        before.actions[0].starts_with(
            "The page file is off. Turn it on for C: with a custom size: initial at least"
        ),
        "{:?}",
        before.actions
    );
    let (inv, after_t) = follow_d4_size_step(&before, &t).expect("a size step");
    assert_eq!(d4(Inv(Some(&inv)), &after_t).state, State::Ok);
}

/// REL-F01: a typical peak above 1.7 times the RAM (and below the 1.8 times of DEC-142's unusual peak) needs more page
/// file than the RAM: D4 stays advised, gives no size step and says why; with a custom page file as large as the RAM,
/// the same. Seen failing before the fix: the step gave the RAM's size, which left the typical peak at 90 % or more.
#[test]
fn d4_gives_no_size_that_cannot_clear_the_trigger() {
    let ram = 32 * GIB_B;
    let t = pressure(ram, gib(56.0));
    for s in [
        pagefile("automatic", "?:\\pagefile.sys"),
        pagefile("custom", "C:\\pagefile.sys 32768 32768"),
    ] {
        let item = d4(Inv(Some(&s)), &t);
        assert_eq!(item.state, State::Advised, "{}", item.summary);
        assert!(
            item.actions
                .iter()
                .all(|a| !a.contains(" as the initial size")),
            "{:?}",
            item.actions
        );
        assert!(
            item.notes.iter().any(|n| n
                == "No page file up to the size of the RAM keeps the typical peak at or below 85 % of the commit \
                    limit: with a page file of 32 GiB (32\u{202F}768 MiB), the typical peak would still be at 87.5 %, \
                    so no size is given."),
            "{:?}",
            item.notes
        );
    }
}

/// REL-F01: a custom page file of the size D4 advises while the trigger still holds (the limit at the typical peak is
/// below the RAM plus that size: the peak came before the size was set, or Windows could not create the file) gets no
/// size step and the note that a larger page file would not clear it. Item 402 (TC-A4) had this case without the note.
#[test]
fn d4_with_its_size_already_set_says_that_a_larger_page_file_would_not_clear_it() {
    let t = memory(81_940_000_000, 3_600, 0);
    let item = d4(
        Inv(Some(&pagefile("custom", "C:\\pagefile.sys 29696 59392"))),
        &t,
    );
    assert!(
        item.actions
            .iter()
            .all(|a| !a.contains(" as the initial size")),
        "{:?}",
        item.actions
    );
    assert!(
        item.notes.iter().any(|n| n
            == "The custom page file already has an initial size of at least 29 GiB (29\u{202F}696 MiB), which keeps \
                the typical peak at or below 85 % of the commit limit. At that peak the limit was 76.6 GiB, less than \
                the RAM plus that size: the peak came before the page file had this size, or Windows could not create \
                it at this size. A larger page file would not clear this."),
        "{:?}",
        item.notes
    );
}

/// REL-F01 (BC-3134): the optional size of a page file Windows manages and enlarges, once set, clears the trigger too:
/// a custom page file is always advisable, so an optional size that left the typical peak at 90 % turned the
/// information into advice. Seen failing before the fix: the optional 19 GiB, once set, gave an advised Warning.
#[test]
fn d4_optional_size_once_set_does_not_turn_the_information_into_advice() {
    let t = memory_with(|m| {
        m.detail.flat_at_limit_seconds = 3;
        m.detail.limit_growths = 3;
        m.detail.limit_high_max_bytes = 92 * GIB_B;
    });
    let before = d4(Inv(Some(&pagefile("automatic", "?:\\pagefile.sys"))), &t);
    assert_eq!(before.state, State::Ok);
    let (inv, after_t) = follow_d4_size_step(&before, &t).expect("the optional size");
    let after = d4(Inv(Some(&inv)), &after_t);
    assert_eq!(after.state, State::Ok, "{}", after.summary);
    // A peak whose size needed exceeds the RAM gets no optional size.
    let big = memory_with(|m| {
        m.ram_bytes = 32 * GIB_B;
        m.commit_peak_bytes = gib(56.0);
        m.commit_limit_at_peak_bytes = gib(60.0);
        m.detail.flat_at_limit_seconds = 3;
        m.detail.limit_growths = 3;
        m.detail.limit_high_max_bytes = gib(60.0);
    });
    let item = d4(Inv(Some(&pagefile("automatic", "?:\\pagefile.sys"))), &big);
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("No custom size is suggested")),
        "{:?}",
        item.notes
    );
}

/// D4 at its bounds: two checked daily peaks, 60 s of pressure in all, and 60 s checked for a stress tool are enough;
/// a single peak day and no day left unchecked add no note on them; the size note names the 4 GiB minimum; the
/// .wslconfig note follows what was read.
#[test]
fn d4_holds_on_its_bounds() {
    let advised = |mode: &str, change: &dyn Fn(&mut MemorySummary)| {
        let mut t = memory(81_940_000_000, 3_600, 0);
        if let Some(m) = t.memory.as_mut() {
            change(m);
        }
        d4(Inv(Some(&pagefile(mode, "?:\\pagefile.sys"))), &t)
    };
    for (what, change) in [
        (
            "two checked days",
            &(|m: &mut MemorySummary| {
                m.peak_days = 2;
                m.peak_days_not_checked = 1;
            }) as &dyn Fn(&mut MemorySummary),
        ),
        ("60 s checked", &|m: &mut MemorySummary| {
            m.peak_days = 3;
            m.commit_high_seconds = 70;
            m.commit_high_not_checked = 10;
        }),
        ("60 s", &|m: &mut MemorySummary| m.commit_high_seconds = 60),
    ] {
        let item = advised("automatic", change);
        assert_eq!(item.state, State::Advised, "{what}: {}", item.summary);
    }
    let item = advised("automatic", &|_| {});
    assert!(
        item.notes.iter().all(|n| !n.starts_with("The peaks of")
            && !n.starts_with("The typical peak is the second-highest")),
        "{:?}",
        item.notes
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("between 4 GiB and the size of the RAM")),
        "{:?}",
        item.notes
    );
    let wsl = |config: &str| {
        let s = snap(&[
            ("pagefile.mode", "automatic"),
            ("pagefile.config", "?:\\pagefile.sys"),
            ("wsl.config", config),
        ]);
        d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 0)).notes
    };
    assert!(
        wsl("sha256:0123abcd")
            .iter()
            .any(|n| n.starts_with("A .wslconfig exists (Perfy reads only its hash)"))
    );
    assert!(
        wsl("unreadable")
            .iter()
            .any(|n| n == "The .wslconfig state is not known for the interactive user.")
    );
}

/// D4's information when the pressure does not recur: a stress run beside 60 s of the PC's own pressure is not the
/// cause; the days at 90 % count days with seconds only; one daily peak is "its peak".
#[test]
fn d4_words_pressure_that_does_not_recur_as_it_was() {
    let day = |n: i64| Date::of(Timestamp::from_secs(NOW - n * 86_400));
    let low = |change: &dyn Fn(&mut MemorySummary)| {
        let t = memory_with(|m| {
            m.commit_peak_bytes = 40 * GIB_B;
            change(m);
        });
        d4(Inv(Some(&pagefile("automatic", "?:\\pagefile.sys"))), &t)
    };
    let stress = low(&|m| {
        m.commit_high_seconds = 60;
        m.stress = Some(StressCommit {
            commit_bytes: gib(249.5),
            high_seconds: 900,
            tool: holder("occt.exe", 190),
        });
    });
    assert!(
        !stress
            .summary
            .contains("a stress test, so no page file change is advised"),
        "{}",
        stress.summary
    );
    let one_day = low(&|m| {
        m.commit_high_seconds = 120;
        m.peak_days = 1;
        m.detail.high_days = vec![(day(2), 120), (day(1), 0)];
    });
    assert!(
        one_day
            .summary
            .contains(" on one day only, but its peak is"),
        "{}",
        one_day.summary
    );
}

/// DEC-204, DEC-205: one episode of 30 s recurs by itself; a page file Windows manages and enlarged is information
/// with the optional size, one it never enlarged has no such step, and a custom page file gets no optional size;
/// without a size that clears the pressure, the note says so only for a page file Windows enlarged.
#[test]
fn d4_reads_the_recurrence_and_the_page_file_windows_manages() {
    let day = |n: i64| Date::of(Timestamp::from_secs(NOW - n * 86_400));
    let start = |n: i64| Timestamp::from_secs(NOW - n * 86_400 - 3_600);
    let run = |mode: &str, peak: u64, change: &dyn Fn(&mut CommitDetail)| {
        let t = memory_with(|m| {
            m.commit_peak_bytes = peak;
            change(&mut m.detail);
        });
        let config = if mode == "custom" {
            "C:\\pagefile.sys 4096 8192"
        } else {
            "?:\\pagefile.sys"
        };
        d4(Inv(Some(&pagefile(mode, config))), &t)
    };
    let one_episode = run("automatic", 81_940_000_000, &|d| {
        d.high_days = vec![(day(1), 40)];
        d.episodes = EpisodeStats::of(&[(start(1), 40)]);
    });
    assert_eq!(one_episode.state, State::Advised, "{}", one_episode.summary);
    let managed = |growths: u32| {
        move |d: &mut CommitDetail| {
            d.flat_at_limit_seconds = 0;
            d.limit_growths = growths;
        }
    };
    let optional = |item: &Item| item.actions.iter().any(|a| a.starts_with("Optional:"));
    let enlarged = run("automatic", 81_940_000_000, &managed(2));
    assert!(
        enlarged
            .summary
            .starts_with("Windows enlarged the page file 2 times")
            && optional(&enlarged),
        "{}",
        enlarged.summary
    );
    let never = run("automatic", 81_940_000_000, &managed(0));
    assert!(
        never
            .summary
            .contains("Windows manages the page file and could still enlarge it")
            && !optional(&never),
        "{}",
        never.summary
    );
    let short = |d: &mut CommitDetail| {
        d.flat_at_limit_seconds = 0;
        d.limit_growths = 2;
        d.high_days = vec![(day(1), 20)];
        d.episodes = EpisodeStats::of(&[(start(1), 20)]);
    };
    let custom = run("custom", 81_940_000_000, &short);
    assert!(!optional(&custom), "{:?}", custom.actions);
    let no_size = |item: &Item| {
        item.notes
            .iter()
            .any(|n| n.starts_with("No custom size is suggested"))
    };
    // A peak of 115 GB with 66.09 GB of RAM: no page file up to the size of the RAM clears the pressure, and the
    // peak is below the unusual one of a stress test or a leak.
    let beyond = |mode: &str, growths: u32| {
        let t = memory_with(|m| {
            m.commit_peak_bytes = 115_000_000_000;
            m.commit_limit_at_peak_bytes = 120_000_000_000;
            m.detail.limit_high_max_bytes = 120_000_000_000;
            short(&mut m.detail);
            m.detail.limit_growths = growths;
        });
        let config = if mode == "custom" {
            "C:\\pagefile.sys 4096 8192"
        } else {
            "?:\\pagefile.sys"
        };
        d4(Inv(Some(&pagefile(mode, config))), &t)
    };
    assert!(no_size(&beyond("automatic", 2)));
    assert!(!no_size(&beyond("automatic", 0)));
    assert!(!no_size(&beyond("custom", 2)));
}

#[test]
fn d4_is_ok_without_sustained_commit_pressure() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let item = d4(Inv(Some(&s)), &memory(40_000_000_000, 30, 0));
    assert_eq!(item.state, State::Ok);
}

#[test]
fn d4_needs_memory_telemetry() {
    let item = d4(Inv(None), &Telemetry::default());
    assert_eq!(item.state, State::InsufficientEvidence);
}

#[test]
fn d4_with_physical_pressure_defers_ram_to_the_mem_rule() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let item = d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 600));
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("Physical memory pressure item"))
    );
}

const GIB_B: u64 = 1 << 30;

fn gib(v: f64) -> u64 {
    (v * GIB_B as f64) as u64
}

fn memory_with(change: impl FnOnce(&mut MemorySummary)) -> Telemetry {
    let mut t = memory(81_940_000_000, 3_600, 0);
    if let Some(m) = t.memory.as_mut() {
        change(m);
    }
    t
}

fn holder(image: &str, gib: u64) -> CommitHolder {
    CommitHolder {
        image: image.to_owned(),
        bytes: gib.saturating_mul(GIB_B),
    }
}

/// DEC-142: a stress-test run committed 249.5 GiB on one day with 61.6 GiB of RAM; the other days stayed near 40 GiB.
/// The collector leaves the stress-tool seconds out, so the typical peak is 40 GiB.
#[test]
fn d4_advises_nothing_when_only_a_stress_tool_pressed_commit() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| {
        m.commit_peak_bytes = 40 * GIB_B;
        m.commit_high_seconds = 0;
        m.peak_days = 5;
        m.stress = Some(StressCommit {
            commit_bytes: gib(249.5),
            high_seconds: 900,
            tool: holder("occt.exe", 190),
        });
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.summary.contains("while occt.exe held 190.0 GiB")
            && item
                .summary
                .contains("a stress test, so no page file change is advised"),
        "{}",
        item.summary
    );
}

/// N4-COL-01 (BC-2686): the summary a spent bound of process-row reads gives (no day's peak checked, so a typical
/// peak of 0) is "not known", never "the pressure does not recur"; with two of seven days not checked and the other
/// days below 90 %, the same.
#[test]
fn d4_with_peaks_not_checked_does_not_say_that_the_pressure_does_not_recur() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    for (peak, days, not_checked) in [(0, 0, 7), (60_000_000_000, 5, 2)] {
        let t = memory_with(|m| {
            m.commit_peak_bytes = peak;
            m.peak_days = days;
            m.peak_days_not_checked = not_checked;
        });
        let item = d4(Inv(Some(&s)), &t);
        assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
        assert!(
            item.summary
                .contains("were not checked for a running stress test")
                && !item.summary.contains("does not recur"),
            "{}",
            item.summary
        );
        assert!(
            item.missing
                .iter()
                .any(|m| m.contains("process rows of the commit peaks")),
            "{:?}",
            item.missing
        );
    }
}

/// N4-COL-01: a lower bound of the typical peak that already reaches 90 % of the limit shows recurring pressure; the
/// advice says that the size comes from the days checked.
#[test]
fn d4_with_a_checked_typical_peak_at_the_limit_still_advises_and_names_the_days_not_checked() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| {
        m.peak_days = 5;
        m.peak_days_not_checked = 2;
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("The peaks of 2 days were not checked for a running stress test")),
        "{:?}",
        item.notes
    );
}

/// N4-DSR-F-02 (BC-2686, delta review F probe P2): with days not checked, the peak of the one day checked is no lower
/// bound of the typical peak, as it may be the one extreme day (BC-950): insufficient evidence, never a pagefile size
/// from it.
#[test]
fn d4_with_one_checked_day_and_days_not_checked_gives_insufficient_evidence() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| {
        m.peak_days = 1;
        m.peak_days_not_checked = 2;
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.summary
            .contains("the peaks of 2 days were not checked for a running stress test"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("process rows of the commit peaks of 2 days")),
        "{:?}",
        item.missing
    );
}

/// N4-DSR-F-01 class sweep (BC-2730): the 60 s of commit at 90 % that D4 needs do not rest on seconds whose hour no
/// stress-tool check covered: with 40 s checked and 60 s not checked, insufficient evidence; with 70 s checked, the
/// advice as before.
#[test]
fn d4_needs_its_60_s_of_pressure_from_seconds_checked_for_a_stress_tool() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    for (not_checked, state) in [(60, State::InsufficientEvidence), (30, State::Advised)] {
        let t = memory_with(|m| {
            m.peak_days = 3;
            m.commit_high_seconds = 100;
            m.commit_high_not_checked = not_checked;
        });
        let item = d4(Inv(Some(&s)), &t);
        assert_eq!(item.state, state, "{not_checked}: {}", item.summary);
        if state == State::InsufficientEvidence {
            assert!(
                item.summary.contains(&format!(
                    "{not_checked} s of that time were not checked for a running stress test"
                )) && item.actions.is_empty(),
                "{}",
                item.summary
            );
        }
    }
}

#[test]
fn d4_sizes_recurring_pressure_from_the_typical_peak_and_stays_within_the_ram() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    // 100 GB of commit on the second-highest day, 66.09 GB of RAM: 100 GB / 0.85 - 66.09 GB = 48.0 GiB, rounded to 49
    // (REL-F01).
    let t = memory_with(|m| {
        m.commit_peak_bytes = 100_000_000_000;
        m.commit_limit_at_peak_bytes = 105_000_000_000;
        m.peak_days = 4;
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised);
    let action = item.actions.first().expect("the pagefile action");
    // The maximum is capped at the 61 whole GiB of RAM instead of 2 x 49 GiB.
    assert!(
        action.contains("initial at least 49 GiB, maximum at least 61 GiB")
            && action.contains("enter 50176 as the initial size and 62464 as the maximum"),
        "{action}"
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("second-highest of 4 daily peaks")),
        "{:?}",
        item.notes
    );
    assert!(
        item.evidence.iter().any(|e| e
            .value
            .contains("typical peak (second-highest of 4 daily peaks)")),
        "{:?}",
        item.evidence
    );
}

#[test]
fn d4_names_the_holder_and_advises_no_pagefile_above_the_cap() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| {
        m.commit_peak_bytes = gib(249.5);
        m.commit_limit_at_peak_bytes = m.commit_peak_bytes + GIB_B;
        m.peak_days = 1;
        m.peak_holder = Some(holder("occt.exe", 190));
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.summary.starts_with(
            "The commit charge (the memory programs reserved) reached 249.5 GiB while occt.exe held 190.0 GiB: most \
             likely a stress test or a memory leak, so no page file change is advised."
        ),
        "{}",
        item.summary
    );
}

#[test]
fn d4_without_a_holder_still_advises_no_pagefile_above_the_cap() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| m.commit_peak_bytes = gib(249.5));
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty());
    assert!(
        item.summary.contains("so no page file change is advised"),
        "{}",
        item.summary
    );
}

#[test]
fn d4_does_not_fire_on_pressure_that_one_day_only_shows() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    // 5400 s at 90 % on the highest day, but the typical (second-highest) peak is 40 GB of 82.25 GB.
    let t = memory_with(|m| {
        m.commit_peak_bytes = 40_000_000_000;
        m.peak_days = 3;
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary.contains(
            "on 3 days, but its typical peak is 48.6 % of the limit (the second-highest of 3 daily peaks): Perfy \
             advises a change only when the typical peak reaches 90 %."
        ) && !item.summary.contains("does not recur"),
        "{}",
        item.summary
    );
}

/// 382/T1-11: Perfy reads no Resource-Exhaustion-Detector event, so its information summaries cannot say that
/// nothing failed.
#[test]
fn d4_never_says_that_nothing_failed() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    for growths in [0, 3] {
        let t = memory_with(|m| {
            m.detail.flat_at_limit_seconds = 3;
            m.detail.limit_growths = growths;
            m.detail.limit_high_max_bytes = 92 * GIB_B;
        });
        let item = d4(Inv(Some(&s)), &t);
        assert_eq!(item.state, State::Ok);
        assert!(
            !item.summary.contains("nothing failed"),
            "{growths}: {}",
            item.summary
        );
    }
}

/// G-01 (item 409): `telemetry` with the System log read over the 30 days before NOW, holding a low virtual memory
/// warning on each day of `days_ago`.
fn with_low_memory(mut t: Telemetry, days_ago: &[i64]) -> Telemetry {
    use crate::advice::inputs::{SystemEvent, SystemLog};
    let at = |d: i64| Timestamp::from_secs(NOW - d * 86_400);
    let events: Vec<(Timestamp, SystemEvent)> = days_ago
        .iter()
        .map(|d| (at(*d), SystemEvent::LowVirtualMemory))
        .collect();
    t.system_log = Some(SystemLog::of_events(at(30), at(0), &events));
    t
}

/// Item 623 (R-B-24): D4's sentence of a System log that begins on the day of the reading names the day once.
#[test]
fn d4_names_the_day_of_a_log_that_began_today_once() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let mut t = with_low_memory(
        memory_with(|m| {
            m.detail.flat_at_limit_seconds = 3;
            m.detail.limit_growths = 3;
            m.detail.limit_high_max_bytes = 92 * GIB_B;
        }),
        &[],
    );
    if let Some(log) = t.system_log.as_mut() {
        log.from = Timestamp::from_secs(NOW - 60);
    }
    let item = d4(Inv(Some(&s)), &t);
    assert!(
        item.summary
            .contains("; Windows logged no low virtual memory warning on 2026-10-04."),
        "{}",
        item.summary
    );
    // Review of item 623: with a warning on that day it read "1 time on 2026-10-04, the last on 2026-10-04".
    let mut warned = with_low_memory(t, &[0]);
    if let Some(log) = warned.system_log.as_mut() {
        log.from = Timestamp::from_secs(NOW - 60);
    }
    let item = d4(Inv(Some(&s)), &warned);
    assert!(
        item.summary
            .contains("; Windows logged a low virtual memory warning 1 time on 2026-10-04."),
        "{}",
        item.summary
    );
}

/// G-01 (REL-F10): with the System log read, D4 says what Windows' own low virtual memory warnings show where it said
/// that Perfy does not read whether a program was refused memory, cites them as evidence and no longer lists them as
/// missing; the warnings never change D4's state (Microsoft calls the event a normal condition: evidence, not a
/// trigger). Before item 409 the summary kept "Perfy does not read ..." and the missing input whatever the log held.
#[test]
fn d4_states_windows_low_virtual_memory_warnings_when_the_log_is_read() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let enlarged = memory_with(|m| {
        m.detail.flat_at_limit_seconds = 3;
        m.detail.limit_growths = 3;
        m.detail.limit_high_max_bytes = 92 * GIB_B;
    });
    let without = d4(Inv(Some(&s)), &enlarged);
    let warned = d4(Inv(Some(&s)), &with_low_memory(enlarged.clone(), &[20, 2]));
    let quiet = d4(Inv(Some(&s)), &with_low_memory(enlarged, &[]));
    assert_eq!(
        (without.state, warned.state, quiet.state),
        (State::Ok, State::Ok, State::Ok)
    );
    assert!(
        warned.summary.contains(
            "as it is designed to; Windows logged a low virtual memory warning 2 times from 2026-09-04 to \
             2026-10-04, the last on 2026-10-02."
        ),
        "{}",
        warned.summary
    );
    assert!(
        quiet.summary.contains(
            "; Windows logged no low virtual memory warning from 2026-09-04 to 2026-10-04."
        ),
        "{}",
        quiet.summary
    );
    assert!(
        without
            .summary
            .contains("Perfy does not read whether a program was refused memory")
    );
    for item in [&warned, &quiet] {
        assert!(
            !item
                .missing
                .iter()
                .any(|m| m.contains("Resource-Exhaustion-Detector")),
            "{:?}",
            item.missing
        );
        assert!(
            item.evidence
                .iter()
                .any(|e| e.value.starts_with("Resource-Exhaustion-Detector 2004: ")),
            "{:?}",
            item.evidence
        );
        // The sentence is in the summary, not repeated in a note.
        assert!(!item.notes.iter().any(|n| n.contains("low virtual memory")));
    }
    // An advised D4 (a custom page file) and a D4 below the trigger carry the sentence as a note, state unchanged.
    let custom = pagefile("custom", "C:\\pagefile.sys 4096 8192");
    for (snapshot, telemetry) in [
        (&custom, memory(81_940_000_000, 3_600, 0)),
        (&s, memory(40_000_000_000, 0, 0)),
    ] {
        let before = d4(Inv(Some(snapshot)), &telemetry);
        let after = d4(Inv(Some(snapshot)), &with_low_memory(telemetry, &[1]));
        assert_eq!(before.state, after.state);
        assert!(
            after.notes.iter().any(|n| n
                == "Windows logged a low virtual memory warning 1 time from 2026-09-04 to 2026-10-04, the last \
                    on 2026-10-03."),
            "{:?}",
            after.notes
        );
        for text in after.user_texts() {
            assert_eq!(
                crate::advice::words::problems(text),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }
}

/// G-01, AGENTS.md section 15: a System log whose window runs backwards is not read: D4 keeps the missing input and
/// cites nothing of it.
#[test]
fn d4_takes_a_backwards_system_log_as_not_read() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let mut t = with_low_memory(memory(81_940_000_000, 3_600, 0), &[1]);
    if let Some(l) = t.system_log.as_mut() {
        std::mem::swap(&mut l.from, &mut l.to);
    }
    let item = d4(Inv(Some(&s)), &t);
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("Resource-Exhaustion-Detector events")),
        "{:?}",
        item.missing
    );
    assert!(
        !item
            .evidence
            .iter()
            .any(|e| matches!(e.source, Source::SystemLog(_)))
    );
}

/// 382/T1-12: the note gave the whole commit charge of the stress-test second as the stress tool's share.
#[test]
fn d4_tells_the_stress_tools_share_apart_from_the_commit_charge() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let mut t = memory(81_940_000_000, 3_600, 0);
    if let Some(m) = t.memory.as_mut() {
        m.stress = Some(StressCommit {
            commit_bytes: 120 * GIB_B,
            high_seconds: 100,
            tool: holder("occt.exe", 50),
        });
    }
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("the commit charge reached 120.0 GiB while occt.exe held 50.0 GiB")),
        "{:?}",
        item.notes
    );
}

/// 382/T1-33: a week without a second at 90 % read "was at 90 % of the commit limit or more for 0 s".
#[test]
fn d4_without_a_high_second_says_the_charge_stayed_below_90_percent() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let item = d4(Inv(Some(&s)), &memory(40_000_000_000, 0, 0));
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary
            .contains("stayed below 90 % of the commit limit")
            && !item.summary.contains("0 s"),
        "{}",
        item.summary
    );
}

/// 382/T1-36: with the page file off the step read "turn it on on C:", a doubled word no fixture reached.
#[test]
fn d4_steps_with_the_page_file_off_pass_the_wording_check() {
    let s = snap(&[("pagefile.mode", "none"), ("wsl.config", "absent")]);
    let item = d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 0));
    assert_eq!(item.state, State::Advised);
    assert!(
        item.actions
            .iter()
            .any(|a| a.starts_with("The page file is off")),
        "{:?}",
        item.actions
    );
    for text in item.actions.iter().chain(&item.notes) {
        assert!(
            crate::advice::words::problems(text).is_empty(),
            "{text}: {:?}",
            crate::advice::words::problems(text)
        );
    }
}

#[test]
fn d4_renders_absurd_values_without_a_panic() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    for ram in [0, 1, u64::MAX] {
        for peak in [0, 1, u64::MAX, u64::MAX / 2] {
            for limit in [0, u64::MAX] {
                let t = memory_with(|m| {
                    m.ram_bytes = ram;
                    m.commit_peak_bytes = peak;
                    m.commit_limit_at_peak_bytes = limit;
                    m.commit_high_seconds = u64::MAX;
                    m.peak_days = u32::MAX;
                    m.stress = Some(StressCommit {
                        commit_bytes: u64::MAX,
                        high_seconds: u64::MAX,
                        tool: holder("occt.exe", 0),
                    });
                });
                let item = d4(Inv(Some(&s)), &t);
                assert!(!item.summary.is_empty());
            }
        }
    }
    let t = memory_with(|m| m.ram_bytes = 0);
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Ok, "zero RAM: no size can be advised");
}

// --- D4 (245): page file growth, recurrence, the RAM, the model step, cause and episodes ---

/// The actions, notes and summary of an item in one text, to check a word appears nowhere.
fn d4_texts(item: &Item) -> String {
    let mut t = item.summary.clone();
    for x in item.actions.iter().chain(&item.notes) {
        t.push('\n');
        t.push_str(x);
    }
    t
}

/// DEC-204: a page file Windows manages and enlarges when commit reaches the limit is designed behaviour: information
/// with the count and the highest limit, an optional custom size whose maximum is never below the largest page file
/// Windows used, and never the word "fixed".
#[test]
fn d4_with_a_system_managed_page_file_that_grew_is_information() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| {
        m.detail.flat_at_limit_seconds = 3;
        m.detail.limit_growths = 3;
        m.detail.limit_high_max_bytes = 92 * GIB_B;
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(
        (item.state, item.severity, item.confidence),
        (State::Ok, Severity::Info, Some(ConfidenceClass::Medium))
    );
    assert!(
        item.summary.starts_with(
            "Windows enlarged the page file 3 times when the commit charge (the memory programs reserved) reached the \
             commit limit (the limit rose to 92.0 GiB), as it is designed to; Perfy does not read whether a program \
             was refused memory."
        ),
        "{}",
        item.summary
    );
    // 92 GiB of limit with 61.6 GiB of RAM: a page file of 31 GiB at least, below 2 x the 29 GiB initial size
    // (REL-F01).
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(
        item.actions[0].starts_with(
            "Optional: a custom page file size may avoid the short waits while Windows enlarges it. Give it an \
             initial size of at least 29 GiB (29\u{202F}696 MiB) and a maximum of at least 58 GiB (59\u{202F}392 \
             MiB): Windows used up to about 30.4 GiB of page file here"
        ) && item.actions[0].contains("enter 29696 as the initial size and 59392 as the maximum"),
        "{}",
        item.actions[0]
    );
    assert!(!d4_texts(&item).contains("fixed"), "{}", d4_texts(&item));
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("Resource-Exhaustion-Detector events")),
        "{:?}",
        item.missing
    );
}

/// A page file Windows manages whose limit stayed unchanged while commit sat at 98 % of it for 10 s or more, on 3
/// days: Windows did not enlarge it; advised, with a custom size and a diagnosis at most medium.
#[test]
fn d4_with_a_system_managed_page_file_flat_at_the_limit_is_advised() {
    let s = pagefile("system managed", "C:\\pagefile.sys 0 0");
    let item = d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 0));
    assert_eq!(
        (item.state, item.severity, item.confidence),
        (
            State::Advised,
            Severity::Warning,
            Some(ConfidenceClass::Medium)
        )
    );
    assert!(
        item.summary.contains(
            "Windows manages the page file but did not enlarge it: the limit stayed the same for 20 min while the charge was at 98 % of it or more"
        ),
        "{}",
        item.summary
    );
    assert!(
        item.actions[0].starts_with("Give the page file on C: a custom size")
            && item
                .notes
                .iter()
                .any(|n| n.contains("assuming the peaks of the last 7 days recur")),
        "{}",
        item.actions[0]
    );
    assert!(!d4_texts(&item).contains("fixed"), "{}", d4_texts(&item));
    assert!(
        item.notes.iter().any(|n| n
            == "Advised: the charge was at 90 % of the limit or more for 60 s or more on 3 days; longest episode 20 min."),
        "{:?}",
        item.notes
    );
}

/// Review F01 of item 373: a page file Windows manages that was enlarged, then stayed flat at the charge, is
/// advised without "did not enlarge it" (false there): the summary says it was enlarged and, at other times, stayed the
/// same (the rises and the flat run are not ordered in time, review F01 of 376).
#[test]
fn d4_says_windows_enlarged_a_page_file_that_then_stayed_flat() {
    let s = pagefile("system managed", "C:\\pagefile.sys 0 0");
    let t = memory_with(|m| m.detail.limit_growths = 2);
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.summary.contains(
            "Windows manages the page file and enlarged it 2 times; at other times the limit stayed the same for 20 min"
        ) && !item.summary.contains("did not enlarge"),
        "{}",
        item.summary
    );
}

/// DEC-205: a minute of short bursts on one day and a 1 s spike on another, with a custom page file too small, is
/// not advised: neither 3 days with 60 s nor one episode of 30 s.
#[test]
fn d4_is_not_advised_for_a_minute_of_bursts_and_a_one_second_spike() {
    let s = pagefile("custom", "C:\\pagefile.sys 1024 2048");
    let day = |n: i64| Date::of(Timestamp::from_secs(NOW - n * 86_400));
    let at = |n: i64, m: i64| Timestamp::from_secs(NOW - n * 86_400 + m * 60);
    let t = memory_with(|m| {
        m.commit_high_seconds = 61;
        m.peak_days = 2;
        m.detail = CommitDetail {
            high_days: vec![(day(2), 60), (day(1), 1)],
            episodes: EpisodeStats::of(&[
                (at(2, 0), 15),
                (at(2, 1), 15),
                (at(2, 2), 15),
                (at(2, 3), 15),
                (at(1, 0), 1),
            ]),
            flat_at_limit_seconds: 15,
            limit_high_max_bytes: 82_250_000_000,
            ..CommitDetail::default()
        };
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(
        (item.state, item.severity),
        (State::Ok, Severity::Info),
        "{}",
        item.summary
    );
    assert!(
        item.summary.contains(
            "not often enough for advice: the charge was at 90 % of the limit or more for 60 s or more on 1 day; longest episode 15 s"
        ),
        "{}",
        item.summary
    );
    assert!(item.actions.is_empty(), "{:?}", item.actions);
}

/// 245: "the RAM was short too" needs 60 s below 10 % available on 2 days; 7 s gives a measured line only.
#[test]
fn d4_says_the_ram_ran_short_only_with_a_minute_on_two_days() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let day = |n: i64| Date::of(Timestamp::from_secs(NOW - n * 86_400));
    let at = |n: i64, s: i64| Timestamp::from_secs(NOW - n * 86_400 + s);
    let t = memory_with(|m| {
        m.physical_pressure_seconds = 7;
        m.detail.low_available_days = vec![(day(2), 5), (day(1), 2)];
        m.detail.low_available = EpisodeStats::of(&[(at(2, 0), 4), (at(2, 100), 1), (at(1, 0), 2)]);
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised);
    assert!(
        !d4_texts(&item).contains("The RAM was short too"),
        "{}",
        d4_texts(&item)
    );
    assert!(
        item.notes.iter().any(|n| n.starts_with(
            "Available memory fell below 10 % of the RAM for 7 s in all, 3 times, longest 4 s"
        )),
        "{:?}",
        item.notes
    );
    let short = d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 600));
    assert!(
        short.summary.contains("The RAM was short too")
            && short
                .notes
                .iter()
                .any(|n| n.contains("Physical memory pressure item")),
        "{}",
        short.summary
    );
}

/// A page file Windows manages at `files` (`pagefile.files`), no `.wslconfig`, and one disk per `(volumes, class)`.
fn pagefile_on(files: Option<&str>, disks: &[(&str, &str)]) -> Snapshot {
    let mut pairs: Vec<(String, String)> = vec![
        ("pagefile.mode".to_owned(), "automatic".to_owned()),
        ("pagefile.config".to_owned(), "?:\\pagefile.sys".to_owned()),
        ("wsl.config".to_owned(), "absent".to_owned()),
    ];
    if let Some(f) = files {
        pairs.push(("pagefile.files".to_owned(), f.to_owned()));
    }
    for (i, (volumes, class)) in disks.iter().enumerate() {
        pairs.push((format!("disk.{i}.class"), (*class).to_owned()));
        pairs.push((format!("disk.{i}.volumes"), (*volumes).to_owned()));
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    snap(&refs)
}

/// Recurring commit pressure with a WSL2 virtual machine in the labels and ollama.exe holding the commit charge (both
/// memory steps apply); `short`: the RAM was short too (below 10 % available for 300 s on 2 days).
fn pressure_with_memory_steps(short: bool) -> Telemetry {
    use crate::advice::inputs::WorkloadUse;
    let mut t = memory(81_940_000_000, 3_600, if short { 600 } else { 0 });
    t.workload_use = Some(WorkloadUse {
        vm_seconds: 600,
        labelled_days: 7,
        ..WorkloadUse::default()
    });
    if let Some(m) = t.memory.as_mut() {
        m.detail.holders = vec![("ollama.exe".to_owned(), 2_000.0)];
        m.detail.holder_seconds = 3_600;
    }
    t
}

/// The first words of each step, in order: the memory steps ("A WSL2", "ollama.exe held") and the page file steps
/// ("Give the page file", "Move the page file").
fn d4_step_heads(item: &Item) -> Vec<String> {
    item.actions
        .iter()
        .map(|a| a.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .collect()
}

/// D-10: with the RAM short too and the page file on a hard disk, the steps that free memory come first, a note says
/// why paging to a hard disk is slow, and a free step moves the page file to the PC's SSD.
#[test]
fn d4_with_short_ram_and_the_page_file_on_a_hard_disk_frees_memory_first_and_moves_it_to_an_ssd() {
    let s = pagefile_on(
        Some("D:\\pagefile.sys"),
        &[("C:", "nvme"), ("D: E:", "hdd")],
    );
    let item = d4(Inv(Some(&s)), &pressure_with_memory_steps(true));
    assert_eq!(item.state, State::Advised);
    assert_eq!(
        d4_step_heads(&item),
        [
            "A WSL2 or",
            "ollama.exe held part",
            "Give the page",
            "Move the page"
        ],
        "{:?}",
        item.actions
    );
    assert!(
        item.actions[2].starts_with("Give the page file on C: a custom size")
            && item.actions[2].contains("select C:, Custom size"),
        "{}",
        item.actions[2]
    );
    assert!(
        item.actions[3].starts_with("Move the page file from D:, a hard disk, to C:, an SSD:")
            && item.actions[3].contains("select D:, No paging file, Set"),
        "{}",
        item.actions[3]
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("The page file is on D:, a hard disk: while the RAM is short")),
        "{:?}",
        item.notes
    );
    for text in item.user_texts() {
        assert_eq!(
            crate::advice::words::problems(text),
            Vec::<String>::new(),
            "{text}"
        );
    }
}

/// D-10: two page files on one hard disk are named together, and each is turned off.
#[test]
fn d4_moves_two_page_files_of_one_hard_disk() {
    let s = pagefile_on(
        Some("D:\\pagefile.sys; E:\\pagefile.sys"),
        &[("C:", "nvme"), ("D: E:", "hdd")],
    );
    let item = d4(Inv(Some(&s)), &pressure_with_memory_steps(true));
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("The page files on D: and E: are on a hard disk: while")),
        "{:?}",
        item.notes
    );
    assert!(
        item.actions.last().is_some_and(|a| a
            .starts_with("Move the page files from D: and E:, on a hard disk, to C:, an SSD:")
            && a.contains(
                "select D:, No paging file, Set; select E:, No paging file, Set, then OK"
            )),
        "{:?}",
        item.actions
    );
}

/// D-10: a custom page file on the hard disk already large enough gets no size step, so the move step carries its
/// sizes to the SSD.
#[test]
fn d4_moves_a_custom_page_file_that_is_large_enough_with_its_sizes() {
    let s = snap(&[
        ("pagefile.mode", "custom"),
        ("pagefile.config", "D:\\pagefile.sys 40960 81920"),
        ("pagefile.files", "D:\\pagefile.sys"),
        ("wsl.config", "absent"),
        ("disk.0.class", "ssd"),
        ("disk.0.volumes", "C:"),
        ("disk.1.class", "hdd"),
        ("disk.1.volumes", "D:"),
    ]);
    let item = d4(Inv(Some(&s)), &pressure_with_memory_steps(true));
    assert_eq!(
        d4_step_heads(&item),
        ["A WSL2 or", "ollama.exe held part", "Move the page"],
        "{:?}",
        item.actions
    );
    assert!(
        item.actions[2].contains(
            "select C:, Custom size, enter the initial and maximum sizes that D: has now, Set"
        ) && item.actions[2].contains("select D:, No paging file, Set"),
        "{}",
        item.actions[2]
    );
}

/// REL-F01, D-10: a page file Windows manages on a hard disk, with a peak that no page file size up to the RAM clears,
/// gets no size step; the move step gives the SSD a page file Windows manages, since there are no sizes to carry.
#[test]
fn d4_moves_a_page_file_windows_manages_without_a_size_when_none_clears_the_pressure() {
    let s = pagefile_on(
        Some("D:\\pagefile.sys"),
        &[("C:", "nvme"), ("D: E:", "hdd")],
    );
    let mut t = pressure_with_memory_steps(true);
    if let Some(m) = t.memory.as_mut() {
        m.ram_bytes = 32 * GIB_B;
        m.commit_peak_bytes = gib(56.0);
        m.commit_limit_at_peak_bytes = gib(59.0);
        m.detail.limit_high_max_bytes = gib(59.0);
    }
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert_eq!(
        d4_step_heads(&item),
        ["A WSL2 or", "ollama.exe held part", "Move the page"],
        "{:?}",
        item.actions
    );
    assert!(
        item.actions[2]
            .contains("select C:, System managed size, Set; select D:, No paging file, Set"),
        "{}",
        item.actions[2]
    );
}

/// D-10: the note without the move step when no disk with a drive letter is an SSD; nothing of D-10 when the RAM was
/// not short, when the page file's drive class is unknown or when the page file's location is not read.
#[test]
fn d4_moves_the_page_file_only_with_short_ram_a_hard_disk_and_an_ssd() {
    let hdd_note = |i: &Item| {
        i.notes
            .iter()
            .any(|n| n.contains("a hard disk: while the RAM is short"))
    };
    let no_ssd = d4(
        Inv(Some(&pagefile_on(
            Some("C:\\pagefile.sys"),
            &[("C: D:", "hdd")],
        ))),
        &pressure_with_memory_steps(true),
    );
    assert!(hdd_note(&no_ssd), "{:?}", no_ssd.notes);
    assert_eq!(
        d4_step_heads(&no_ssd),
        ["A WSL2 or", "ollama.exe held part", "Give the page"],
        "{:?}",
        no_ssd.actions
    );
    let unchanged = ["Give the page", "A WSL2 or", "ollama.exe held part"];
    for (files, disks, short) in [
        (
            Some("D:\\pagefile.sys"),
            &[("C:", "nvme"), ("D:", "hdd")][..],
            false,
        ),
        (
            Some("D:\\pagefile.sys"),
            &[("C:", "nvme"), ("D:", "unknown")][..],
            true,
        ),
        (Some("D:\\pagefile.sys"), &[("C:", "nvme")][..], true),
        (None, &[("C:", "nvme"), ("D:", "hdd")][..], true),
        (
            Some("C:\\pagefile.sys"),
            &[("C:", "ssd"), ("D:", "hdd")][..],
            true,
        ),
    ] {
        let item = d4(
            Inv(Some(&pagefile_on(files, disks))),
            &pressure_with_memory_steps(short),
        );
        assert_eq!(
            d4_step_heads(&item),
            unchanged,
            "{files:?} {disks:?} {short}: {:?}",
            item.actions
        );
        assert!(
            !hdd_note(&item),
            "{files:?} {disks:?} {short}: {:?}",
            item.notes
        );
    }
}

/// DEC-206 (AR-01): the step "unload the models" only when the cause names an inference runtime or local AI covers
/// most of the high seconds; a game holding the commit gives none.
#[test]
fn d4_names_local_models_only_when_its_cause_does() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let with = |holders: &[(&str, f64)], labels: &[(Option<Workload>, u64)]| {
        let t = memory_with(|m| {
            m.detail.holders = holders.iter().map(|(i, w)| ((*i).to_owned(), *w)).collect();
            m.detail.holder_seconds = if holders.is_empty() { 0 } else { 3_600 };
            m.detail.labels = labels.to_vec();
        });
        d4(Inv(Some(&s)), &t)
    };
    let unload = |i: &Item| i.actions.iter().find(|a| a.contains("unload")).cloned();
    let runtime = with(&[("ollama.exe", 2_000.0), ("game.exe", 1_000.0)], &[]);
    assert!(
        unload(&runtime)
            .is_some_and(|a| a.starts_with(
                "ollama.exe held part of the commit charge while it was at 90 % of the limit or more: unload"
            )),
        "{:?}",
        runtime.actions
    );
    let labelled = with(&[], &[(Some(Workload::Ai), 2_880), (None, 720)]);
    assert!(
        unload(&labelled).is_some_and(|a| a.starts_with(
            "Local AI ran in 80 % of the seconds at 90 % of the limit or more: unload"
        )),
        "{:?}",
        labelled.actions
    );
    let game = with(
        &[("game.exe", 2_500.0)],
        &[(Some(Workload::Game), 3_000), (Some(Workload::Ai), 600)],
    );
    assert_eq!(unload(&game), None, "{:?}", game.actions);
}

/// Review 575-tests-1: high seconds whose labels were left out (item 575) count in the labels' shares. 1000 s labelled
/// AI on one day and 3000 s of a day whose label block did not read: AI is 25 % of the high seconds, below
/// `D4_AI_LABEL_SHARE`, so no "unload the models" step, and the cause line names the share not read. Before, the AI
/// day read as 100 % of the seconds and gave the step.
#[test]
fn d4_counts_the_high_seconds_whose_labels_were_left_out_in_the_label_shares() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = memory_with(|m| {
        m.commit_high_seconds = 4_000;
        m.detail.holders = vec![("game.exe".to_owned(), 2_000.0)];
        m.detail.holder_seconds = 4_000;
        m.detail.labels = vec![(Some(Workload::Ai), 1_000)];
        m.detail.labels_not_read = 3_000;
    });
    let item = d4(Inv(Some(&s)), &t);
    let cause = item.evidence.first().map(|e| e.value.clone());
    let unload = item.actions.iter().any(|a| a.contains("unload"));
    assert_eq!(
        (cause.as_deref(), unload),
        (
            Some(
                "game.exe 50 % of the commit charge, other 50 %; Local AI 25 %, labels not read 75 %"
            ),
            false
        )
    );
}

/// DEC-206 on a week shaped like the advice review's section 3a: 80 episodes on 6 days, the three largest on 11-08,
/// 11-09 and 11-12, all while gaming, the game holding most private bytes, Windows enlarging the page file: the
/// cause and when lines come first, the item is information and names no model.
#[test]
fn d4_names_the_cause_and_the_episodes_of_the_review_week() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let at = |d: i64, h: i64, m: i64| {
        // 2026-11-08 is day 20 765 after 1970-01-01.
        Timestamp::from_secs((20_765 + d) * 86_400 + h * 3_600 + m * 60)
    };
    let mut episodes = EpisodeStats::default();
    for (start, seconds) in [
        (at(0, 16, 23), 21),
        (at(1, 20, 35), 77),
        (at(4, 11, 43), 22),
    ] {
        episodes.push(start, seconds);
    }
    for n in 0..77 {
        episodes.push(at(n % 6, 2, n), 8);
    }
    let t = memory_with(|m| {
        m.commit_high_seconds = 759;
        m.detail = CommitDetail {
            high_days: (0..6).map(|d| (Date::of(at(d, 0, 0)), 120)).collect(),
            episodes,
            holders: vec![
                ("game.exe".to_owned(), 0.71 * 759.0),
                ("Discord.exe".to_owned(), 0.05 * 759.0),
            ],
            holder_seconds: 759,
            labels: vec![(Some(Workload::Game), 759)],
            limit_growths: 2,
            limit_high_max_bytes: 92 * GIB_B,
            ..CommitDetail::default()
        };
    });
    let item = d4(Inv(Some(&s)), &t);
    let lines: Vec<(String, &str)> = item
        .evidence
        .iter()
        .take(2)
        .map(|e| (e.source.text(), e.value.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (
                "cause".to_owned(),
                "game.exe 71 % of the commit charge, Discord.exe 5.0 %, other 24 %; Gaming 100 %"
            ),
            (
                "when".to_owned(),
                "80 times on 6 days, 12 min in all; longest 77 s on 2026-11-09 20:35 UTC, 22 s on 2026-11-12 11:43, \
                 21 s on 2026-11-08 16:23"
            ),
        ]
    );
    assert_eq!(item.state, State::Ok);
    assert!(
        item.actions.iter().all(|a| !a.contains("unload")),
        "{:?}",
        item.actions
    );
}

/// DEC-206: without process rows D4 takes its cause from the stored COMMIT episodes, and without either it says
/// that nothing is attributed.
#[test]
fn d4_falls_back_to_the_commit_episodes_then_says_not_attributed() {
    use crate::advice::workload_rules::{EpisodeSummary, ResourceRef};
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let episode = EpisodeSummary {
        resource: ResourceRef::new(crate::score::ResourceKind::Commit, "sys"),
        start: Timestamp::from_secs(NOW - 3_600),
        end: Timestamp::from_secs(NOW - 3_540),
        sustained: true,
        tags: crate::label::Tags::EMPTY,
        workload: Some(Workload::Build),
        top: vec![("cl.exe".to_owned(), 0.6)],
    };
    let cause = |fallback: Vec<EpisodeSummary>| {
        let t = memory_with(|m| m.detail.fallback = fallback);
        d4(Inv(Some(&s)), &t).evidence[0].value.clone()
    };
    assert_eq!(
        cause(vec![episode]),
        "cl.exe 60 % of the commit charge, other 40 %; Compiling 100 %"
    );
    assert_eq!(
        cause(Vec::new()),
        "not attributed: the process rows of these seconds were not read, and no commit episode is stored"
    );
}

/// I3: a label series that did not read is a missing input of D4's cause; I4: a stored COMMIT episode that starts
/// before D4's window counts only its seconds within it.
#[test]
fn d4_names_unread_labels_and_cuts_fallback_episodes_to_its_window() {
    use crate::advice::workload_rules::{EpisodeSummary, ResourceRef};
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let episode = |start: i64, end: i64, image: &str| EpisodeSummary {
        resource: ResourceRef::new(crate::score::ResourceKind::Commit, "sys"),
        start: Timestamp::from_secs(start),
        end: Timestamp::from_secs(end),
        sustained: true,
        tags: crate::label::Tags::EMPTY,
        workload: None,
        top: vec![(image.to_owned(), 1.0)],
    };
    let from = NOW - 7 * 86_400;
    let t = memory_with(|m| {
        m.detail.labels_unread = true;
        m.detail.fallback = vec![
            // 1000 s before the window and 100 s inside it.
            episode(from - 1_000, from + 100, "early.exe"),
            episode(NOW - 3_600, NOW - 3_500, "late.exe"),
        ];
    });
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(
        item.evidence[0].value,
        "early.exe 50 % of the commit charge, late.exe 50 %; no workload 100 %"
    );
    assert!(
        item.missing.iter().any(|m| m == D4_LABELS_MISSING),
        "{:?}",
        item.missing
    );
}

// --- D5 ---

fn x3d(cpu: &str, plan: &str, service: &str, game_mode: &str) -> Snapshot {
    snap(&[
        ("cpu.name", cpu),
        ("power.plan", plan),
        ("x3d.service", service),
        ("x3d.driver", "1.0.0.12"),
        ("game_mode", game_mode),
    ])
}

#[test]
fn d5_is_ok_for_the_documented_configuration() {
    let s = x3d(
        "AMD Ryzen 9 9950X3D 16-Core Processor",
        "Balanced",
        "running",
        "on",
    );
    assert_eq!(
        d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW)).state,
        State::Ok
    );
}

#[test]
fn d5_lists_each_wrong_setting() {
    let s = x3d(
        "AMD Ryzen 9 9950X3D 16-Core Processor",
        "High performance",
        "stopped",
        "on",
    );
    let item = d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.actions.len(), 2);
}

/// LUI-45: a stopped service whose start type is already Automatic only needs to be started.
#[test]
fn d5_words_the_service_action_from_its_start_type() {
    let with_start = |start: &str| {
        let s = snap(&[
            ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
            ("game_mode", "on"),
            ("power.plan", "Balanced"),
            ("x3d.driver", "1.0.0.12"),
            ("x3d.service", "stopped"),
            ("x3d.service_start", start),
        ]);
        d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW)).actions
    };
    assert_eq!(
        with_start("automatic"),
        ["Start the amd3dvcacheSvc service (its start type is already Automatic)."]
    );
    assert_eq!(
        with_start("manual"),
        ["Set the amd3dvcacheSvc service to Automatic in Services (services.msc), then start it."]
    );
}

/// The 9950X3D with the Balanced plan and Game Mode on, and `extra` X3D keys.
fn x3d_with(extra: &[(&str, &str)]) -> Item {
    let mut pairs = vec![
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("game_mode", "on"),
    ];
    if !extra.iter().any(|(k, _)| *k == "power.plan") {
        pairs.push(("power.plan", "Balanced"));
    }
    pairs.extend_from_slice(extra);
    d5(Inv(Some(&snap(&pairs))), &[], Timestamp::from_secs(NOW))
}

/// 382/T1-13: a service that is not installed was to be started before the step that installs it, and a disabled
/// service cannot be started before its start type changes.
#[test]
fn d5_installs_a_missing_service_first_and_sets_a_disabled_one_to_automatic_before_starting_it() {
    let absent = x3d_with(&[("x3d.service", "absent"), ("x3d.driver", "absent")]);
    assert_eq!(absent.actions.len(), 1, "{:?}", absent.actions);
    assert!(
        absent.actions[0].starts_with("Install the AMD chipset driver package")
            && absent.actions[0].contains("amd3dvcacheSvc"),
        "{:?}",
        absent.actions
    );
    let disabled = x3d_with(&[
        ("x3d.service", "stopped"),
        ("x3d.service_start", "disabled"),
        ("x3d.driver", "1.0.0.12"),
    ]);
    assert!(
        disabled.actions.first().is_some_and(|a| a
            .starts_with("Set the amd3dvcacheSvc service to Automatic")
            && a.contains("then start it")),
        "{:?}",
        disabled.actions
    );
}

/// 382/T1-44: `power.plan` reads "custom" for any plan Perfy does not name; quoted, it read as a plan named custom.
#[test]
fn d5_names_a_custom_power_plan_as_such() {
    let item = x3d_with(&[
        ("power.plan", "custom"),
        ("x3d.service", "running"),
        ("x3d.driver", "1.0.0.12"),
    ]);
    assert!(
        item.actions
            .first()
            .is_some_and(|a| a.contains("a custom plan") && !a.contains("\"custom\"")),
        "{:?}",
        item.actions
    );
}

/// D-04 (item 395): the agent reads the Xbox Game Bar as not installed: an Info step to install it, after the other
/// steps; before, the card passed with a note that the check does not require it.
#[test]
fn d5_asks_to_install_the_xbox_game_bar_when_the_agent_reads_it_absent() {
    let item = x3d_with(&[
        ("x3d.service", "running"),
        ("x3d.driver", "1.0.0.12"),
        ("game_bar", "absent"),
    ]);
    assert_eq!(
        (item.state, item.severity, item.actions.as_slice()),
        (
            State::Advised,
            Severity::Info,
            [GAME_BAR_INSTALL_STEP.to_owned()].as_slice()
        )
    );
    assert!(keys(&item).contains(&"game_bar"), "{:?}", keys(&item));
    let more = x3d_with(&[
        ("power.plan", "High performance"),
        ("x3d.service", "running"),
        ("x3d.driver", "1.0.0.12"),
        ("game_bar", "absent"),
    ]);
    assert_eq!(
        more.actions.last().map(String::as_str),
        Some(GAME_BAR_INSTALL_STEP),
        "{:?}",
        more.actions
    );
    assert_eq!(more.actions.len(), 2, "{:?}", more.actions);
}

/// D-04 (item 395), fault cases: only `absent` gives the Game Bar step. A passed card says what it checked
/// (R399-F04): the Game Bar present is named in the summary; the agent's query failed (`unknown`), a garbage value,
/// or no report (no agent, an older collector's snapshot) give a note that it is not known, never a step.
/// 382/T1-46: no note repeats the certainty sentence.
#[test]
fn d5_gives_a_game_bar_step_only_when_absent_and_says_what_it_checked() {
    let base = [("x3d.service", "running"), ("x3d.driver", "1.0.0.12")];
    let without = x3d_with(&base);
    assert_eq!((without.state, without.actions.len()), (State::Ok, 0));
    assert!(
        !without.summary.contains("Xbox Game Bar"),
        "{}",
        without.summary
    );
    let notes = without.notes.join(" ");
    assert!(
        notes.contains("not known yet: Perfy's agent reads it")
            && !notes.contains("community guidance"),
        "{notes}"
    );
    let with = |value: &str| {
        let mut pairs = base.to_vec();
        pairs.push(("game_bar", value));
        x3d_with(&pairs)
    };
    let present = with("present");
    assert_eq!((present.state, present.actions.len()), (State::Ok, 0));
    assert!(
        present.summary.contains("Game Mode and the Xbox Game Bar"),
        "{}",
        present.summary
    );
    assert!(
        !present.notes.join(" ").contains("Xbox Game Bar"),
        "{:?}",
        present.notes
    );
    for value in ["unknown", "Absent ", "maybe", ""] {
        let item = with(value);
        assert_eq!(
            (&item.state, &item.summary, item.actions.len()),
            (&without.state, &without.summary, 0),
            "{value:?}"
        );
        assert!(
            item.notes
                .join(" ")
                .contains("not known: Perfy's agent could not read it"),
            "{value:?}: {:?}",
            item.notes
        );
    }
}

#[test]
fn d5_does_not_apply_to_single_ccd_or_non_x3d_processors() {
    for cpu in [
        "AMD Ryzen 7 9800X3D 8-Core Processor",
        "AMD Ryzen 9 9950X 16-Core Processor",
    ] {
        let s = x3d(cpu, "Balanced", "stopped", "off");
        assert_eq!(
            d5(Inv(Some(&s)), &[], Timestamp::from_secs(NOW)).state,
            State::NotApplicable,
            "{cpu}"
        );
    }
}

/// CS-C2: two CCDs with the same 32 MiB of L3, or 32 and 16 MiB, show no V-Cache layout (a CCD with V-Cache has at
/// least 64 MiB), so for an X3D model outside the CPU table which cores have V-Cache stays unknown.
#[test]
fn d5_takes_no_ccd_under_64_mib_of_l3_for_v_cache() {
    for (ccd0, ccd1) in [("33554432", "33554432"), ("33554432", "16777216")] {
        let pairs = [
            ("cpu.name", "AMD Ryzen 9 1234X3D"),
            ("cpu.pkg0.ccd0.l3_bytes", ccd0),
            ("cpu.pkg0.ccd1.l3_bytes", ccd1),
        ];
        let item = d5(Inv(Some(&snap(&pairs))), &[], Timestamp::from_secs(NOW));
        assert_eq!(item.missing.len(), 1, "{ccd0} {ccd1}");
        assert!(
            item.missing[0].contains("Windows reports")
                && item.missing[0].contains("shows no V-Cache layout"),
            "{ccd0} {ccd1}: {:?}",
            item.missing
        );
    }
}

/// D5's history reads each setting's value now: a power plan, a V-Cache driver and Game Mode that are good again are
/// said to be so.
#[test]
fn d5_history_says_a_setting_is_good_again() {
    let at = Timestamp::from_secs(NOW - 86_400);
    let change = |key: &str, old: &str, new: &str| ChangeEvent {
        at,
        key: key.to_owned(),
        old: Some(old.to_owned()),
        new: Some(new.to_owned()),
    };
    let s = x3d(
        "AMD Ryzen 9 9950X3D 16-Core Processor",
        "Balanced",
        "running",
        "on",
    );
    let item = d5(
        Inv(Some(&s)),
        &[
            change("power.plan", "Balanced", "High performance"),
            change("x3d.driver", "1.0.0.12", "absent"),
            change("game_mode", "on", "off"),
        ],
        Timestamp::from_secs(NOW),
    );
    for again in ["is Balanced again", "is present again", "is on again"] {
        assert!(
            item.notes.iter().any(|n| n.contains(again)),
            "{again}: {:?}",
            item.notes
        );
    }
}

/// D3 reads Re-Size BAR as the inventory states it: off with no BAR size read is off, an unknown state with a BAR as
/// large as the graphics memory is not off; the summary sizes the window it names (1.0 GiB) and names none as large as
/// the graphics memory.
#[test]
fn d3_reads_the_state_and_the_window_as_they_are() {
    let off_no_bar = snap(&[
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.vram", "16 GiB"),
        ("gpu.0.resizable_bar", "off"),
    ]);
    assert_eq!(d3(Inv(Some(&off_no_bar)), &[]).state, State::Advised);
    assert_ne!(
        d3(Inv(Some(&gpus("16188.5 MiB", "unknown"))), &[]).state,
        State::Advised
    );
    let gib = d3(Inv(Some(&gpus("1 GiB", "off"))), &[]);
    assert!(
        gib.summary.contains("reaches only 1.0 GiB of its"),
        "{}",
        gib.summary
    );
    let whole = d3(Inv(Some(&gpus("16188.5 MiB", "off"))), &[]);
    assert!(!whole.summary.contains("reaches only"), "{}", whole.summary);
}

/// The primary GPU of two equal discrete cards is the first (PG-06, ties: the lower index).
#[test]
fn the_primary_gpu_of_two_equal_cards_is_the_first() {
    let s = snap(&[
        ("gpu.0.kind", "discrete"),
        ("gpu.0.vram", "16 GiB"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.1.kind", "discrete"),
        ("gpu.1.vram", "16 GiB"),
        ("gpu.1.device", "10de:2684"),
    ]);
    assert_eq!(primary_gpu_device(Inv(Some(&s))), Some("1002:7550"));
}

/// 249 (AR-07): D1 on a laptop cites what tells it is one: the lid, battery and chassis keys read, else the CPU table's
/// laptop row.
#[test]
fn d1_on_a_laptop_cites_what_tells_it_is_one() {
    let with = |extra: &[(&str, &str)]| {
        let mut pairs = vec![
            ("bios.version", "1.A50"),
            ("bios.date", "2025-02-14"),
            ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
            ("cpu.microcode", "0x0B404027"),
        ];
        pairs.extend_from_slice(extra);
        d1(Inv(Some(&snap(&pairs))), &pinned(), today())
    };
    let lid = with(&[
        ("system.lid", "yes"),
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ]);
    assert!(
        keys(&lid).contains(&"system.lid") && !keys(&lid).contains(&"cpu.name"),
        "{:?}",
        keys(&lid)
    );
    let row = with(&[("cpu.name", "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz")]);
    assert!(
        row.evidence.iter().any(|e| e.value.contains(", mobile)")),
        "{:?}",
        row.evidence
    );
}

/// A CRC count that rose once on a drive with no SMR fact is watched (248: one rise is a note, two advise).
#[test]
fn d6_watches_a_crc_count_that_rose_once() {
    let t = Telemetry {
        disks: vec![DiskSummary {
            model: "WDC WD40EFZX-68AWUN0".to_owned(),
            protocol: DiskProtocol::Ata,
            crc_errors: Some(CounterSpan {
                first: 3,
                first_at: Timestamp::from_secs(NOW - 3 * 86_400),
                last: 4,
                last_at: Timestamp::from_secs(NOW),
                rises: 1,
                last_rise_at: Some(Timestamp::from_secs(NOW - 86_400)),
            }),
        }],
        ..Telemetry::default()
    };
    let item = d6(Inv(None), &t, &PlatformFacts::builtin(), today());
    assert_eq!(
        item.state,
        State::Watching { until: None },
        "{}",
        item.summary
    );
}

// --- D6 ---

fn hdd(first: u64, last: u64) -> Telemetry {
    Telemetry {
        disks: vec![
            DiskSummary {
                model: "WDC WD60EZAZ-00SF3B0".to_owned(),
                protocol: DiskProtocol::Ata,
                crc_errors: Some(CounterSpan {
                    first,
                    first_at: Timestamp::from_secs(NOW - 3 * 86_400),
                    last,
                    last_at: Timestamp::from_secs(NOW),
                    // Two separate rises when the count moved (248: one rise is a note).
                    rises: if last > first { 2 } else { 0 },
                    last_rise_at: (last > first).then(|| Timestamp::from_secs(NOW)),
                }),
            },
            DiskSummary {
                model: "WD_BLACK SN850X 2000GB".to_owned(),
                protocol: DiskProtocol::Nvme,
                crc_errors: None,
            },
        ],
        ..Telemetry::default()
    }
}

#[test]
fn d6_watches_an_smr_disk_with_a_stable_crc_count() {
    let item = d6(
        Inv(None),
        &hdd(746, 746),
        &PlatformFacts::builtin(),
        today(),
    );
    assert_eq!(item.state, State::Watching { until: None });
    assert!(item.summary.contains("SMR"));
    // Item 383 (T2-11, T2-12): the date is the oldest kept reading (item 390: Perfy's first only while it keeps
    // every reading); D6 advises, never alerts; no NVMe drive is assumed. D-06: the rises count within 30 days.
    let first = Date::of(Timestamp::from_secs(NOW - 3 * 86_400));
    assert!(
        item.summary.contains(&format!(
            "The SATA link error count of WDC WD60EZAZ-00SF3B0 is 746, unchanged since the oldest reading Perfy \
             keeps, on {first}: these errors happened before it. Perfy advises a cable check if the count rises on \
             2 separate occasions within 30 days."
        )),
        "{}",
        item.summary
    );
    assert!(
        !item.summary.contains("alert") && !item.summary.contains("NVMe"),
        "{}",
        item.summary
    );
}

#[test]
fn d6_advises_the_cable_when_the_crc_count_rises() {
    let item = d6(
        Inv(None),
        &hdd(746, 751),
        &PlatformFacts::builtin(),
        today(),
    );
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Warning);
    // Item 383 (T2-14): the disk is named and switched off first. D-06 (item 390, T2-10): only the rises of the
    // last 30 days count, so the step says when the item ends, and promises no alert.
    assert_eq!(
        item.actions,
        [
            "Shut down and switch off the power supply, then reseat or replace the SATA data cable of WDC \
             WD60EZAZ-00SF3B0, and check its port on the board and the connector on the disk.",
            "If the count rises again after the change, try another SATA port and another cable. Perfy counts the \
             rises of the last 30 days: once the count has not risen for 30 days, this item is no longer advised.",
        ]
    );
    assert!(
        item.summary.contains(&format!(
            "rose in the last 30 days: WDC WD60EZAZ-00SF3B0 (2 separate rises, the last on {}, to 751).",
            today()
        )),
        "{}",
        item.summary
    );
    assert!(
        item.actions.iter().all(|a| !a.contains("alert")),
        "{:?}",
        item.actions
    );
}

/// D-06 (item 390): a count that rose while Perfy kept readings, but not in the last 30 days (the collector counts
/// only the rises of that window), is a watch with the date of its last rise: no step, no advice.
#[test]
fn d6_rises_older_than_the_window_are_a_watch_with_the_last_rise_dated() {
    let mut t = hdd(746, 751);
    let last_rise = Timestamp::from_secs(NOW - 40 * 86_400);
    if let Some(c) = t.disks[0].crc_errors.as_mut() {
        c.rises = 0;
        c.last_rise_at = Some(last_rise);
    }
    let i = d6(Inv(None), &t, &PlatformFacts::builtin(), today());
    assert_eq!(i.state, State::Watching { until: None }, "{i:?}");
    assert!(i.actions.is_empty(), "{:?}", i.actions);
    assert!(
        i.summary.contains(&format!(
            "The SATA link error count of WDC WD60EZAZ-00SF3B0 is 751 and has not risen in the last 30 days; it \
             last rose on {}. ",
            Date::of(last_rise)
        )) && i.summary.ends_with(
            "Perfy advises a cable check if the count rises on 2 separate occasions within 30 days."
        ),
        "{}",
        i.summary
    );
    assert!(!i.summary.contains("rose once"), "{}", i.summary);
}

/// 248 (DEC-205, AR-04): one rise of the CRC count is one event: a watch with its date; a second rise is advised.
#[test]
fn d6_one_crc_increment_is_a_note_with_its_date_and_a_second_rise_is_advised() {
    let mut t = hdd(746, 747);
    if let Some(c) = t.disks[0].crc_errors.as_mut() {
        c.rises = 1;
        c.last_rise_at = Some(Timestamp::from_secs(NOW - 86_400));
    }
    let i = d6(Inv(None), &t, &PlatformFacts::builtin(), today());
    assert_eq!(i.state, State::Watching { until: None }, "{i:?}");
    assert!(i.actions.is_empty(), "{:?}", i.actions);
    // D-06 (item 390): the rise is one of the last 30 days, and a second one advises within 30 days.
    assert!(
        i.summary.contains(&format!(
            "WDC WD60EZAZ-00SF3B0 rose once in the last 30 days, on {}, to 747.",
            Date::of(Timestamp::from_secs(NOW - 86_400))
        )) && i.summary.contains("if it rises again within 30 days."),
        "{}",
        i.summary
    );
    let i = d6(
        Inv(None),
        &hdd(746, 751),
        &PlatformFacts::builtin(),
        today(),
    );
    assert_eq!(i.state, State::Advised);
    assert!(i.summary.contains("2 separate rises"), "{}", i.summary);
}

#[test]
fn d6_does_not_call_a_drive_smr_without_a_fact() {
    let item = d6(Inv(None), &hdd(0, 0), &PlatformFacts::none(), today());
    assert_eq!(item.state, State::Ok);
    // Item 383 (T2-13): a model the facts file does not list (a SATA SSD, or a hard disk not known as SMR) is named
    // in the reason, which no longer says that the recording technology of each model was read.
    assert_eq!(
        item.why.as_deref(),
        Some(
            "the link error counts are read from the drives; WDC WD60EZAZ-00SF3B0 is not in the facts file's list \
             of shingled (SMR) hard disks"
        )
    );
    assert!(
        !item.notes.iter().any(|n| n.contains("SMR unknown")),
        "{:?}",
        item.notes
    );
}

/// Item 387 (T2-13): a SATA drive the inventory classes as an SSD is left out of the SMR lookup: shingled recording
/// concerns hard disks, and the reason says the SSD is one instead of "not in the list of shingled hard disks".
#[test]
fn d6_leaves_a_sata_ssd_out_of_the_smr_lookup() {
    let mut t = hdd(0, 0);
    t.disks[0].model = "Samsung SSD 870 EVO 1TB".to_owned();
    let inv = snap(&[
        ("disk.0.model", "Samsung SSD 870 EVO 1TB"),
        ("disk.0.class", "ssd"),
    ]);
    let item = d6(Inv(Some(&inv)), &t, &PlatformFacts::none(), today());
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.why.as_deref(),
        Some(
            "the link error counts are read from the drives; Samsung SSD 870 EVO 1TB is an SSD by the inventory, \
             which shingled recording does not concern"
        )
    );
}

#[test]
fn d6_uses_only_valid_smr_facts() {
    let mut facts = PlatformFacts::none();
    facts.smr.push(Fact::new(
        SmrDrive {
            model: "WDC WD60EZAZ".to_owned(),
            rated_tb_per_year: None,
        },
        today().add_days(-200),
        "Western Digital SMR disclosure (2020)",
        None,
    ));
    let item = d6(Inv(None), &hdd(0, 0), &facts, today());
    assert_eq!(item.state, State::Ok);
}

#[test]
fn d6_cites_the_rated_workload_of_an_smr_fact() {
    let mut facts = PlatformFacts::none();
    facts.smr.push(Fact::new(
        SmrDrive {
            model: "WDC WD60EZAZ".to_owned(),
            rated_tb_per_year: Some(55),
        },
        today(),
        "fixture manual",
        None,
    ));
    let item = d6(Inv(None), &hdd(746, 746), &facts, today());
    assert!(item.summary.contains("SMR"), "{}", item.summary);
    assert!(
        item.evidence.iter().any(|e| e
            .value
            .starts_with("rated workload < 55 TB/year (fixture manual, as of ")),
        "{:?}",
        item.evidence
    );
}

// --- D7 ---

fn wifi(degraded: u32, wan: u32) -> Telemetry {
    // 432: labels over the 30 days of the window, 8 h a day.
    wifi_labelled(degraded, wan, 30 * 8 * 3600, 30)
}

/// [`wifi`] with `seconds` of labelled use on `labelled_days` days.
fn wifi_labelled(degraded: u32, wan: u32, seconds: u64, labelled_days: u32) -> Telemetry {
    Telemetry {
        workload_use: Some(WorkloadUse {
            labelled_days,
            labelled_seconds: seconds,
            ..WorkloadUse::default()
        }),
        network: Some(NetworkSummary {
            from: Timestamp::from_secs(NOW - 86_400),
            to: Timestamp::from_secs(NOW),
            primary: LinkKind::WiFi,
            wifi_rssi_median_dbm: Some(-58),
            wifi_degraded_episodes: Some(degraded),
            wan_bound_episodes: Some(wan),
            // 248: each weak-link episode 90 s long, one per day.
            wifi_degraded_days: Some(weak_days(degraded, 90)),
            episodes_window: Some((
                Timestamp::from_secs(NOW - 30 * 86_400),
                Timestamp::from_secs(NOW),
            )),
        }),
        ..Telemetry::default()
    }
}

/// `n` weak-link episodes of `seconds` each, one per day, the newest today.
fn weak_days(n: u32, seconds: i64) -> EpisodeDays {
    EpisodeDays::of((0..i64::from(n)).map(|d| {
        let start = Timestamp::from_secs(NOW - d * 86_400 - 3_600);
        (
            start,
            Timestamp::from_secs(NOW - d * 86_400 - 3_600 + seconds),
        )
    }))
}

#[test]
fn d7_gives_no_advice_from_the_link_type_alone() {
    assert_eq!(d7(&wifi(0, 0)).state, State::Ok);
    assert_eq!(d7(&wifi(2, 0)).state, State::Ok);
}

#[test]
fn d7_advises_a_wired_link_after_degraded_episodes() {
    let item = d7(&wifi(3, 0));
    assert_eq!(item.state, State::Advised);
}

/// 248 (DEC-205, AR-02, AR-04): D7 states the window of its episodes and their days, and advises a cable only when
/// the weak link recurs: 3 days with 60 s or more, or one episode of 10 min.
#[test]
fn d7_names_its_window_and_advises_only_a_recurring_weak_link() {
    let mut t = wifi(4, 0);
    if let Some(n) = t.network.as_mut() {
        // Four short episodes on two days.
        n.wifi_degraded_days = Some(EpisodeDays::of([0, 0, 1, 1].iter().map(|d: &i64| {
            let start = Timestamp::from_secs(NOW - d * 86_400 - 3_600);
            (start, Timestamp::from_secs(NOW - d * 86_400 - 3_540))
        })));
    }
    let i = d7(&t);
    assert_eq!(i.state, State::Ok, "{i:?}");
    assert!(
        i.summary.contains("not often enough for advice")
            && i.summary
                .contains("advice needs 60 s or more on each of 3 days"),
        "{}",
        i.summary
    );
    assert!(
        i.evidence
            .iter()
            .any(|e| e.source.text() == "telemetry NET episodes window"),
        "{:?}",
        i.evidence
    );
    if let Some(n) = t.network.as_mut() {
        // One sustained episode of 10 min.
        n.wifi_degraded_days = Some(weak_days(3, 600));
    }
    assert_eq!(d7(&t).state, State::Advised);
}

/// 432 (BC-3236): "never weak" and "not often enough" are claims about the labelled time. A service that labelled 69 s
/// gives no such verdict; the former code answered "never weak ... between <30 days ago> and <today>" from it.
#[test]
fn d7_with_seconds_of_labels_waits_instead_of_saying_the_link_was_never_weak() {
    for (degraded, wan) in [(0, 0), (0, 5), (2, 0), (2, 5)] {
        let item = d7(&wifi_labelled(degraded, wan, 69, 1));
        assert_eq!(item.state, State::InsufficientEvidence, "{degraded} {wan}");
        assert!(item.confidence.is_none() && !item.concludes());
        assert_eq!(
            item.summary,
            "The PC uses Wi-Fi, but Perfy has 1 min of labelled use on 1 day so far, too little to tell whether the \
             link is weak while the network limits the PC.",
            "{degraded} {wan}"
        );
        assert_eq!(
            item.missing,
            ["waiting for data: 69 s of labelled use (at least 3600 s)"]
        );
        for t in item.user_texts() {
            assert!(!t.contains("never weak") && !t.contains("between"), "{t}");
        }
    }
    // Without any label the item says so, and never "0 days".
    let none = d7(&wifi_labelled(0, 0, 0, 0));
    assert_eq!(none.state, State::InsufficientEvidence);
    assert!(
        none.summary.contains("Perfy has no labelled use so far"),
        "{}",
        none.summary
    );
}

/// 432: the minimum is one hour of labelled use, on both sides; the evidence names the labelled time next to the
/// window that was read.
#[test]
fn d7_needs_an_hour_of_labelled_use() {
    assert_eq!(
        d7(&wifi_labelled(0, 0, 3599, 1)).state,
        State::InsufficientEvidence
    );
    let hour = d7(&wifi_labelled(0, 0, 3600, 1));
    assert_eq!(hour.state, State::Ok, "{}", hour.summary);
    assert!(
        hour.summary
            .contains("in 1.0 h of labelled use on 1 day: no advice"),
        "{}",
        hour.summary
    );
    assert!(
        hour.evidence
            .iter()
            .any(|e| e.source.text() == "telemetry NET episodes window"
                && e.value
                    .ends_with(", with 1.0 h of labelled use on 1 day in it")),
        "{:?}",
        hour.evidence
    );
}

/// 432: a recurring weak link is advised whatever the labelled time (the episodes were seen), and the advice names that
/// time, not the window that was read.
#[test]
fn d7_advises_a_recurring_weak_link_from_few_labels_and_names_them() {
    let item = d7(&wifi_labelled(3, 0, 600, 1));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.summary
            .starts_with("The Wi-Fi link was weak 3 times in 10 min of labelled use on 1 day while the network limited"),
        "{}",
        item.summary
    );
    // Episodes with no label at all (the collector builds none) name no labelled time rather than "no labelled use".
    let bare = d7(&wifi_labelled(3, 0, 0, 0));
    assert_eq!(bare.state, State::Advised, "{}", bare.summary);
    assert!(
        bare.summary
            .starts_with("The Wi-Fi link was weak 3 times while the network limited"),
        "{}",
        bare.summary
    );
}

#[test]
fn d7_never_advises_ethernet_for_an_internet_limit() {
    let item = d7(&wifi(0, 5));
    assert_eq!(item.state, State::Ok);
    assert!(item.summary.contains("from the Internet connection"));
}

/// Item 383 (T2-15): Internet-limited episodes next to weak-link episodes that do not recur: the text names both,
/// never "not from the Wi-Fi link".
#[test]
fn d7_names_weak_link_episodes_next_to_an_internet_limit() {
    let item = d7(&wifi(2, 5));
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary.starts_with(
            "The PC uses Wi-Fi. The Internet connection limited the network 5 times in 240 h of labelled use on 30 \
             days, and the Wi-Fi link was weak 2 times, not often enough for advice: 2 times on 2 days"
        ),
        "{}",
        item.summary
    );
    assert!(!item.summary.contains("not from the Wi-Fi link"));
}

/// Item 383 (T2-17, T2-18, T2-19, T2-46): the texts say what was recorded: no weak link at all, weak "at times"
/// within the window, the interface with the most traffic, and no threshold repeated in an advised item.
#[test]
fn d7_texts_say_what_was_recorded() {
    let none = d7(&wifi(0, 0));
    assert!(
        none.summary
            .starts_with("The PC uses Wi-Fi, and the link was never weak while the network limited the PC in 240 h of labelled use on 30 days: "),
        "{}",
        none.summary
    );
    let few = d7(&wifi(2, 0));
    assert!(
        few.summary
            .starts_with("The PC uses Wi-Fi, and the link was weak at times in 240 h of labelled use on 30 days, "),
        "{}",
        few.summary
    );
    let advised = d7(&wifi(3, 0));
    assert_eq!(advised.state, State::Advised);
    assert!(
        advised
            .summary
            .contains("a link speed under half its median of the last 7 days")
            && !advised.summary.contains("advice needs"),
        "{}",
        advised.summary
    );
    assert!(
        !advised.actions.iter().any(|a| a.contains("6 GHz")),
        "{:?}",
        advised.actions
    );
    let mut wired = wifi(0, 0);
    if let Some(n) = wired.network.as_mut() {
        n.primary = LinkKind::Ethernet;
    }
    assert_eq!(
        d7(&wired).summary,
        "The network link with the most traffic in the last 24 h is not Wi-Fi."
    );
    // BC-3091: without a signal-strength median the reason does not claim one.
    let mut no_rssi = wifi(0, 0);
    if let Some(n) = no_rssi.network.as_mut() {
        n.wifi_rssi_median_dbm = None;
    }
    assert_eq!(
        d7(&no_rssi).why.as_deref(),
        Some("the link type is read from Windows, and the weak-link episodes from Perfy's records")
    );
    for i in [none, few, advised] {
        for t in i.user_texts() {
            assert_eq!(
                crate::advice::words::problems(t),
                Vec::<String>::new(),
                "{t}"
            );
        }
    }
}

// --- D8 ---

fn path(acls: &[&str]) -> Snapshot {
    let mut pairs = vec![("path.entries".to_owned(), acls.len().to_string())];
    for (i, acl) in acls.iter().enumerate() {
        pairs.push((format!("path.{i:03}.dir"), format!("C:\\Dir{i}")));
        pairs.push((format!("path.{i:03}.acl"), (*acl).to_owned()));
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    snap(&refs)
}

#[test]
fn d8_advises_fixing_a_folder_writable_by_authenticated_users() {
    let s = path(&[
        "admin-only",
        "writable by non-admins: Authenticated Users (0x001301BF)",
    ]);
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Warning);
    assert!(keys(&item).contains(&"path.001.acl"));
}

#[test]
fn d8_treats_service_sid_writers_as_information() {
    for acl in [
        "writable by service accounts only: S-1-5-80-1-2-3-4-5",
        "writable by non-admins: S-1-5-80-1-2-3-4-5 (0x001F01FF)",
    ] {
        let s = path(&["admin-only", acl]);
        let item = d8(Inv(Some(&s)));
        assert_eq!(item.state, State::Ok, "{acl}");
        // Item 383 (T2-08): what holds is that no user account can write, not "no security problem".
        assert!(
            item.notes.iter().any(|n| n
                == "1 PATH folder can be written only by a service account (C:\\Dir1): no user account can place \
                    files there, only that service's own code; information only."),
            "{:?}",
            item.notes
        );
    }
}

/// Item 383 (T2-02): the summary names who can place DLLs from the trustee the collector found, not "any user".
#[test]
fn d8_names_who_can_write_from_the_trustee() {
    for (acl, who) in [
        (
            "writable by non-admins: Authenticated Users (0x001301BF)",
            "any signed-in user",
        ),
        ("writable by non-admins: owner Users", "any signed-in user"),
        (
            "writable by non-admins: a local or domain account (0x001301BF)",
            "one local or domain account",
        ),
        (
            "writable by non-admins: owner a local or domain account",
            "the folder's owner, an account other than an administrator",
        ),
        (
            "writable by non-admins: Guests (0x001301BF)",
            "guest accounts",
        ),
        (
            "writable by non-admins: All Application Packages (0x001301BF)",
            "Store apps",
        ),
    ] {
        let s = path(&[acl]);
        let item = d8(Inv(Some(&s)));
        assert_eq!(
            item.summary,
            format!(
                "1 machine PATH folder is writable by non-administrators, so {who} can place DLLs there that a \
                 SYSTEM or service process may load."
            ),
            "{acl}"
        );
    }
}

/// Item 383 (T2-03): a missing folder only administrators can create next to a folder whose permissions could not be
/// read: not "nothing to fix" at High, but the open check that the same unreadable folder gives alone.
#[test]
fn d8_does_not_pass_a_missing_folder_next_to_an_unreadable_one() {
    let s = snap(&[
        ("path.entries", "2"),
        ("path.000.dir", "C:\\Locked"),
        ("path.000.acl", "unreadable: access denied"),
        ("path.001.dir", "C:\\Program Files\\Vendor\\bin"),
        ("path.001.acl", "missing"),
        ("path.001.parent", "C:\\Program Files"),
        ("path.001.parent_acl", "admin-only"),
    ]);
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::InsufficientEvidence, "{item:?}");
    assert_eq!(item.confidence, None);
    assert_eq!(
        item.summary,
        "1 machine PATH folder does not exist; only administrators can create it; 1 machine PATH folder could not be \
         checked (its permissions could not be read)."
    );
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.missing
            .iter()
            .any(|m| m == "a readable ACL for C:\\Locked"),
        "{:?}",
        item.missing
    );
    // With a missing folder whose creation was not checked, the advised item names the unreadable folder too.
    let s = snap(&[
        ("path.entries", "2"),
        ("path.000.dir", "C:\\Locked"),
        ("path.000.acl", "unreadable: access denied"),
        ("path.001.dir", "Q:\\bin"),
        ("path.001.acl", "missing"),
        ("path.001.parent_acl", "no existing parent folder"),
    ]);
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert!(
        item.summary.ends_with(
            "1 machine PATH folder could not be checked (its permissions could not be read)."
        ),
        "{}",
        item.summary
    );
}

/// One missing PATH folder `dir` whose nearest existing parent is `parent` with `parent_acl` (absent keys
/// when `None`, as in snapshots before M7a.13), after an admin-only one.
fn missing_folder(dir: &str, parent: Option<(&str, &str)>) -> Snapshot {
    let mut pairs = vec![
        ("path.entries", "2"),
        ("path.000.dir", "C:\\WINDOWS\\system32"),
        ("path.000.acl", "admin-only"),
        ("path.001.dir", dir),
        ("path.001.acl", "missing"),
    ];
    if let Some((p, acl)) = parent {
        pairs.push(("path.001.parent", p));
        pairs.push(("path.001.parent_acl", acl));
    }
    snap(&pairs)
}

#[test]
fn d8_warns_about_a_missing_folder_a_non_administrator_can_create() {
    // Nested: C:\Tools does not exist either; its parent C:\ lets Authenticated Users create folders.
    let s = missing_folder(
        "C:\\Tools\\bin",
        Some((
            "C:\\",
            "creatable by non-admins: Authenticated Users (0x00000004)",
        )),
    );
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Warning);
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    assert_eq!(
        item.summary,
        "1 machine PATH folder does not exist and a non-administrator can create it, so any signed-in user can \
         place DLLs there that a SYSTEM or service process may load."
    );
    // Item 383 (T2-07): where the PATH is edited, the trustee without its access mask, and the commands that create
    // the folder for administrators only, from the first missing folder (C:\Tools) down.
    assert_eq!(
        item.actions.first().map(String::as_str),
        Some(
            "Remove C:\\Tools\\bin from the machine PATH (Settings, System, About, Advanced system settings, \
             Environment Variables, then Path under System variables): the folder does not exist, and C:\\ lets \
             Authenticated Users create it. If a program needs the folder, create it in a Command Prompt run as \
             administrator with write access for administrators only, since a folder created there may inherit the \
             write permission of other users: mkdir \"C:\\Tools\" && icacls \"C:\\Tools\" /inheritance:r /grant:r \
             \"*S-1-5-18:(OI)(CI)F\" \"*S-1-5-32-544:(OI)(CI)F\" \"*S-1-5-32-545:(OI)(CI)RX\" && mkdir \
             \"C:\\Tools\\bin\"."
        )
    );
    assert!(keys(&item).contains(&"path.001.parent_acl"));
}

#[test]
fn d8_gives_information_for_a_missing_folder_only_administrators_can_create() {
    let s = missing_folder(
        "C:\\Program Files\\Vendor\\bin",
        Some(("C:\\Program Files", "admin-only")),
    );
    let item = d8(Inv(Some(&s)));
    // 249 (AR-09): no risk, so information with the tidying as a note, not an advised item.
    assert_eq!(item.state, State::Ok);
    assert_eq!(item.severity, Severity::Info);
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    assert_eq!(
        item.summary,
        "1 machine PATH folder does not exist; only administrators can create it. Nobody else can place files \
         there: nothing to fix."
    );
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(item.notes.iter().any(|n| n.starts_with("Optional tidying")));
    assert!(keys(&item).contains(&"path.001.parent"));
}

#[test]
fn d8_does_not_check_a_missing_folder_whose_parent_acl_is_unreadable() {
    let s = missing_folder(
        "C:\\Locked\\bin",
        Some(("C:\\Locked", "unreadable: access denied")),
    );
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Info);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert!(item.summary.contains("was not checked"));
    assert!(item.notes.iter().any(|n| n.contains(
        "Not checked: whether a non-administrator can create C:\\Locked\\bin: the ACL of its nearest existing \
         parent could not be read (access denied)."
    )));
}

#[test]
fn d8_does_not_check_missing_folders_without_a_parent_or_from_older_snapshots() {
    for (parent, why) in [
        (
            Some(("", "no existing parent folder")),
            "no parent folder exists",
        ),
        (
            None,
            "the permissions of its parent folder are not in the inventory",
        ),
    ] {
        let s = match parent {
            Some((_, acl)) => snap(&[
                ("path.entries", "1"),
                ("path.001.dir", "Q:\\bin"),
                ("path.001.acl", "missing"),
                ("path.001.parent_acl", acl),
            ]),
            None => missing_folder("Q:\\bin", None),
        };
        let item = d8(Inv(Some(&s)));
        assert_eq!(item.severity, Severity::Info, "{why}");
        assert!(item.notes.iter().any(|n| n.contains(why)), "{why}");
    }
}

#[test]
fn d8_treats_a_parent_only_services_can_create_in_as_information() {
    let s = missing_folder(
        "C:\\ProgramData\\Vendor\\bin",
        Some((
            "C:\\ProgramData\\Vendor",
            "creatable by service accounts only: S-1-5-80-1-2-3-4-5",
        )),
    );
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.severity, Severity::Info);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("can be created only by administrators and service accounts"))
    );
}

#[test]
fn parent_acl_texts_are_parsed_and_unknown_ones_are_not_checked() {
    assert_eq!(parent_verdict("admin-only"), ParentVerdict::AdminOnly);
    assert_eq!(
        parent_verdict("creatable by non-admins: Users (0x00000004)"),
        ParentVerdict::Creatable("Users (0x00000004)".to_owned())
    );
    assert!(matches!(
        parent_verdict("writable by non-admins: Users"),
        ParentVerdict::NotChecked(_)
    ));
}

#[test]
fn d8_cannot_conclude_on_unreadable_folders() {
    let s = path(&["admin-only", "unreadable: access denied"]);
    assert_eq!(d8(Inv(Some(&s))).state, State::InsufficientEvidence);
}

#[test]
fn indices_are_numeric_and_unique() {
    let s = snap(&[
        ("gpu.10.vram", "1 GiB"),
        ("gpu.2.vram", "1 GiB"),
        ("gpu.2.bar_max", "1 GiB"),
        ("gpu.count", "2"),
        ("gpu.x.vram", "1 GiB"),
    ]);
    assert_eq!(Inv(Some(&s)).indices("gpu"), ["2", "10"]);
}

/// BC-48: the latest change is chosen by its time, not by its position in the input.
#[test]
fn d3_cites_the_latest_bar_change_whatever_the_input_order() {
    let s = gpus("16 GiB", "on");
    let change = |secs: i64, old: &str, new: &str| ChangeEvent {
        at: Timestamp::from_secs(secs),
        key: "gpu.1.resizable_bar".to_owned(),
        old: Some(old.to_owned()),
        new: Some(new.to_owned()),
    };
    let newest = change(NOW - 86_400, "off", "on");
    let older = change(NOW - 10 * 86_400, "on", "off");
    for changes in [[newest.clone(), older.clone()], [older, newest]] {
        let item = d3(Inv(Some(&s)), &changes);
        let cited: Vec<&Source> = item
            .evidence
            .iter()
            .map(|e| &e.source)
            .filter(|s| matches!(s, Source::Change { .. }))
            .collect();
        assert_eq!(
            cited,
            [&Source::Change {
                key: "gpu.1.resizable_bar".to_owned(),
                at: Timestamp::from_secs(NOW - 86_400)
            }]
        );
    }
}

/// #85 (BC-04): after the integrated GPU was turned off, the discrete GPU moved from `gpu.1` to `gpu.0`; D3 cites
/// the discrete GPU's own Resizable BAR change (made at `gpu.1`), not the "off -> on" that the move wrote at `gpu.0`.
#[test]
fn d3_cites_the_discrete_gpu_s_own_bar_change_after_it_moved() {
    let s = snap(&[
        ("gpu.count", "1"),
        ("gpu.0.bar_max", "16 GiB"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.resizable_bar", "on"),
        ("gpu.0.vram", "16188.5 MiB"),
    ]);
    let change = |days: i64, key: &str, old: Option<&str>, new: Option<&str>| ChangeEvent {
        at: Timestamp::from_secs(NOW.saturating_sub(days.saturating_mul(86_400))),
        key: key.to_owned(),
        old: old.map(str::to_owned),
        new: new.map(str::to_owned),
    };
    let changes = [
        change(9, "gpu.1.resizable_bar", Some("off"), Some("on")),
        change(2, "gpu.0.device", Some("1002:13C0"), Some("1002:7550")),
        change(2, "gpu.0.kind", Some("integrated"), Some("discrete")),
        change(2, "gpu.0.resizable_bar", Some("off"), Some("on")),
        change(2, "gpu.1.device", Some("1002:7550"), None),
        change(2, "gpu.1.kind", Some("discrete"), None),
        change(2, "gpu.1.resizable_bar", Some("on"), None),
    ];
    let item = d3(Inv(Some(&s)), &changes);
    assert_eq!(item.state, State::Ok);
    let cited: Vec<(&Source, &str)> = item
        .evidence
        .iter()
        .filter(|e| matches!(e.source, Source::Change { .. }))
        .map(|e| (&e.source, e.value.as_str()))
        .collect();
    assert_eq!(
        cited,
        [(
            &Source::Change {
                key: "gpu.1.resizable_bar".to_owned(),
                at: Timestamp::from_secs(NOW - 9 * 86_400)
            },
            "off -> on"
        )]
    );
}

#[test]
fn d7_without_stored_episodes_cannot_judge_a_wifi_link() {
    let mut t = wifi(0, 0);
    if let Some(n) = t.network.as_mut() {
        n.wifi_degraded_episodes = None;
        n.wan_bound_episodes = None;
    }
    let item = d7(&t);
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(item.evidence.iter().any(|e| e.value == "median -58 dBm"));
}

/// BC-74: PATH entries the collector never opens are listed as not checked (Info), with the action to
/// remove network folders.
#[test]
fn d8_lists_network_path_entries_as_not_checked() {
    let s = snap(&[
        ("path.entries", "3"),
        ("path.000.dir", "C:\\WINDOWS\\system32"),
        ("path.000.acl", "admin-only"),
        ("path.001.dir", "\\\\127.0.0.1\\c$\\Tools"),
        ("path.001.acl", "network path: not checked"),
        ("path.002.dir", "bin"),
        ("path.002.acl", "relative path: not checked"),
    ]);
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Info);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert_eq!(
        item.summary,
        "1 machine PATH folder is on the network and was not checked; 1 machine PATH entry is not an absolute \
         drive path and was not checked."
    );
    assert!(item.actions.iter().any(|a| a.starts_with(
        "Remove the network folders (\\\\127.0.0.1\\c$\\Tools) from the machine PATH (Settings, System, About, \
         Advanced system settings, Environment Variables, then Path under System variables): whoever controls the \
         share"
    )));
    assert!(item.actions.iter().any(|a| a.contains("(bin)")));
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("a network path, which Perfy never opens"))
    );
}

#[test]
fn d8_keeps_a_writable_folder_a_warning_next_to_a_network_entry() {
    let s = path(&[
        "writable by non-admins: Authenticated Users (0x001301BF)",
        "network path: not checked",
    ]);
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.severity, Severity::Warning);
    assert!(
        item.actions
            .iter()
            .any(|a| a.starts_with("Remove the network folders"))
    );
}

#[test]
fn d8_ok_names_service_only_folders_in_its_summary() {
    let s = path(&[
        "admin-only",
        "writable by service accounts only: S-1-5-80-1-2-3-4-5",
    ]);
    let item = d8(Inv(Some(&s)));
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "No machine PATH folder is writable by a non-administrator user; 1 is writable by service accounts only."
    );
    let s = path(&["admin-only"]);
    assert_eq!(
        d8(Inv(Some(&s))).summary,
        "Every machine PATH folder is writable by administrators only."
    );
}

// --- Memory profile name (#113 D2-DOCP) ---

/// A processor `cpu` (`cpu.name`) with two modules of `kind` (`memory.<i>.type`, empty: not written).
fn platform(cpu: &str, kind: &str) -> Snapshot {
    let mut pairs = vec![("cpu.name", cpu)];
    if !kind.is_empty() {
        pairs.push(("memory.0.type", kind));
        pairs.push(("memory.1.type", kind));
    }
    snap(&pairs)
}

fn d2_title(s: &Snapshot) -> &'static str {
    crate::advice::family_title(RuleId::D2, Inv(Some(s)))
}

/// #113 (BC-2881): an AM5 processor with DDR5 names EXPO.
#[test]
fn the_memory_profile_is_expo_on_am5_with_ddr5() {
    let s = platform("AMD Ryzen 9 9950X3D 16-Core Processor", "DDR5");
    assert_eq!(d2_title(&s), "Memory profile (EXPO)");
}

/// #113 (BC-2881): an AM4 processor with DDR4 names XMP or DOCP, from the memory type or, without it, from the
/// processor's socket; never EXPO, which DDR4 has not.
#[test]
fn the_memory_profile_is_xmp_or_docp_on_am4_with_ddr4() {
    let titles = [
        d2_title(&platform("AMD Ryzen 7 5800X3D 8-Core Processor", "DDR4")),
        d2_title(&platform("AMD Ryzen 7 5800X3D 8-Core Processor", "")),
        // A processor the facts do not list: the memory type alone tells the generation.
        d2_title(&platform("AMD Ryzen 5 3600 6-Core Processor", "DDR4")),
    ];
    assert_eq!(titles, ["Memory profile (XMP or DOCP)"; 3]);
}

/// #113: Intel names XMP with DDR4 and DDR5.
#[test]
fn the_memory_profile_is_xmp_on_intel() {
    let titles = [
        d2_title(&platform("13th Gen Intel(R) Core(TM) i9-13900K", "DDR5")),
        d2_title(&platform("12th Gen Intel(R) Core(TM) i5-12400F", "DDR4")),
    ];
    assert_eq!(titles, ["Memory profile (XMP)"; 2]);
}

/// #113: without the processor's vendor, or on AMD without the memory generation and a listed processor, the title
/// names no profile.
#[test]
fn an_unknown_platform_names_no_memory_profile() {
    let titles = [
        d2_title(&snap(&[])),
        d2_title(&platform("AMD Ryzen 5 3600 6-Core Processor", "")),
        d2_title(&platform("AMD Ryzen 5 3600 6-Core Processor", "LPDDR5")),
    ];
    assert_eq!(titles, ["Memory profile"; 3]);
}

/// #113 (BC-2881): D2's step on AM4 with a DDR4 kit names XMP and DOCP, never EXPO.
#[test]
fn d2_on_am4_names_xmp_or_docp_and_never_expo() {
    let mut pairs: Vec<(String, String)> = vec![(
        "cpu.name".to_owned(),
        "AMD Ryzen 7 5800X3D 8-Core Processor".to_owned(),
    )];
    for i in 0..2 {
        for (k, v) in [
            ("part_number", "F4-3600C16D-32GTZNC"),
            ("size", "16 GiB"),
            ("speed", "2133 MT/s"),
            ("configured_speed", "2133 MT/s"),
            ("type", "DDR4"),
        ] {
            pairs.push((format!("memory.{i}.{k}"), v.to_owned()));
        }
    }
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let s = snap(&refs);
    let item = d2(
        Inv(Some(&s)),
        &PlatformFacts::builtin(),
        today(),
        &Telemetry::default(),
    );
    let texts = item.user_texts().join("\n");
    assert!(
        item.state == State::Advised && texts.contains("DOCP") && !texts.contains("EXPO"),
        "{item:?}"
    );
}

/// #88 (DEC-184): a period without recording widens D4's window but adds no second of data; the verdict and its
/// steps stay the same.
#[test]
fn d4_gives_the_same_verdict_when_a_stopped_period_widens_its_window() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let in_a_row = d4(Inv(Some(&s)), &memory(81_940_000_000, 3_600, 0));
    let stopped = memory_with(|m| m.from = Timestamp::from_secs(NOW - 30 * 86_400));
    let around_a_stop = d4(Inv(Some(&s)), &stopped);
    assert_eq!(
        (in_a_row.state, in_a_row.confidence, &in_a_row.actions),
        (
            around_a_stop.state,
            around_a_stop.confidence,
            &around_a_stop.actions
        )
    );
}

/// D8's step removes the entry of the trustee that may write by its well-known SID, or by a SID the collector wrote
/// as such; an account Perfy does not name is removed through the folder's Security tab.
#[test]
fn d8_removes_each_writer_by_its_sid() {
    for (trustee, sid) in [
        ("Everyone", "S-1-1-0"),
        ("Guests", "S-1-5-32-546"),
        ("Interactive", "S-1-5-4"),
        ("Creator Owner", "S-1-3-0"),
        ("All Application Packages", "S-1-15-2-1"),
        ("S-1-5-21-1-2-3-1001", "S-1-5-21-1-2-3-1001"),
    ] {
        let acl = format!("writable by non-admins: {trustee} (0x001301BF)");
        let item = d8(Inv(Some(&path(&[acl.as_str()]))));
        assert!(
            item.actions
                .iter()
                .any(|a| a.contains(&format!("/remove:g \"*{sid}\""))),
            "{trustee}: {:?}",
            item.actions
        );
    }
    // Follow-up of review R447 (F2-a): the placeholder of an account Perfy does not name gets the Security-tab
    // step too; it got no removal step, so the folder stayed writable after every step.
    for placeholder in ["a local or domain account", OTHER_ACCOUNT] {
        let acl = format!("writable by non-admins: {placeholder} (0x001301BF)");
        let item = d8(Inv(Some(&path(&[acl.as_str()]))));
        assert!(
            item.actions.iter().any(|a| a.starts_with(
                "Remove the account that may write from the folder's Properties, Security tab"
            )),
            "{placeholder}: {:?}",
            item.actions
        );
        assert!(item.actions.iter().all(|a| !a.contains("/remove:g")));
    }
}

/// D8's texts for the entries it cannot check, the trustees of a parent folder, and the missing folders it could not
/// check or only services can create.
#[test]
fn d8_words_what_it_could_not_check_and_who_can_create_a_folder() {
    let device = d8(Inv(Some(&path(&["device path: not checked"]))));
    assert_eq!(
        device.summary,
        "1 machine PATH entry is not an absolute drive path and was not checked."
    );
    let network = d8(Inv(Some(&path(&["network path: not checked"]))));
    assert_eq!(
        (network.state, network.confidence),
        (State::Advised, Some(ConfidenceClass::Medium))
    );
    for (acl, whom) in [
        (
            "creatable by non-admins: NULL DACL",
            "everyone (it has no access list)",
        ),
        (
            "creatable by non-admins: no owner",
            "accounts other than administrators (it has no owner)",
        ),
    ] {
        let item = d8(Inv(Some(&missing_folder(
            "C:\\Tools\\bin",
            Some(("C:\\Tools", acl)),
        ))));
        assert!(
            item.actions
                .iter()
                .any(|a| a.contains(&format!("C:\\Tools lets {whom} create it"))),
            "{acl}: {:?}",
            item.actions
        );
    }
    let unchecked = d8(Inv(Some(&missing_folder("Q:\\bin", None))));
    assert!(
        unchecked
            .summary
            .contains("whether a non-administrator can create it was not checked"),
        "{}",
        unchecked.summary
    );
    let service = d8(Inv(Some(&missing_folder(
        "C:\\ProgramData\\Vendor\\bin",
        Some((
            "C:\\ProgramData\\Vendor",
            "creatable by service accounts only: S-1-5-80-1-2-3-4-5",
        )),
    ))));
    assert!(
        service
            .notes
            .iter()
            .any(|n| n.contains("only that service's own code")),
        "{:?}",
        service.notes
    );
}

// --- Item 530: readings that could not be read ---

/// Item 530 (BC-977): an entry of `Telemetry::not_read` for `metric` of `entity`, of 4 h.
fn not_read(metric: &str, entity: &str) -> NotRead {
    NotRead {
        metric: metric.to_owned(),
        entity: entity.to_owned(),
        seconds: 4 * 3600,
        cause: format!(
            "{metric}: the block of 2026-10-03T04:00:00Z does not decode (bad checksum)"
        ),
        oldest: false,
    }
}

/// `t` with `entries` not read.
fn with_not_read(mut t: Telemetry, entries: &[NotRead]) -> Telemetry {
    t.not_read = entries.to_vec();
    t
}

/// Item 530 (BC-977): commit readings that could not be read may hold the peaks: D4 concludes only the pressure the
/// readings read show, from two daily peaks or more, and names what it could not read. Before, the same summary gave
/// "stayed below 90 %" or "not often enough" as if every reading had been read.
#[test]
fn d4_with_commit_readings_not_read_concludes_only_the_pressure_they_show() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let commit = [not_read("mem.commit", "mem")];
    // The pressure the readings read show (typical peak at 99.6 % on 5 days): advised, the size a lower bound.
    let shown = d4(
        Inv(Some(&s)),
        &with_not_read(memory_with(|m| m.peak_days = 5), &commit),
    );
    assert_eq!(shown.state, State::Advised, "{}", shown.summary);
    assert!(
        shown.notes.iter().any(|n| n
            == "The readings of the commit charge (the memory programs reserved) over 4.0 h could not be read: the \
                size comes from the other readings and may be too small."),
        "{:?}",
        shown.notes
    );
    assert!(
        shown.missing.iter().any(|m| m.starts_with(
            "telemetry mem.commit: 4.0 h of readings could not be read (mem.commit: the block of"
        )),
        "{:?}",
        shown.missing
    );
    // What they do not show is not known: below 90 %, one daily peak, no memory summary at all.
    for (what, t) in [
        (
            "a typical peak below 90 %",
            memory_with(|m| {
                m.peak_days = 5;
                m.commit_peak_bytes = 40 * GIB_B;
            }),
        ),
        ("one daily peak", memory_with(|m| m.peak_days = 1)),
        ("no summary", Telemetry::default()),
    ] {
        let before = d4(Inv(Some(&s)), &t);
        let item = d4(Inv(Some(&s)), &with_not_read(t, &commit));
        assert_eq!(
            item.state,
            State::InsufficientEvidence,
            "{what}: {}",
            item.summary
        );
        assert_ne!(before.summary, item.summary, "{what}");
        assert!(
            item.summary
                .contains("over 4.0 h of the last 7 days could not be read")
                && item.actions.is_empty()
                && item.confidence.is_none(),
            "{what}: {}",
            item.summary
        );
    }
}

/// Review 530-tests-7: D4 names the commit series whose readings could not be read, each with its own time: the commit
/// limit alone is not "the commit charge readings", and two series' times are not merged into the larger one.
#[test]
fn d4_names_each_commit_series_not_read_with_its_own_time() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let limit = NotRead {
        seconds: 2 * 3600,
        ..not_read("mem.commit.limit", "mem")
    };
    let shown = d4(
        Inv(Some(&s)),
        &with_not_read(
            memory_with(|m| m.peak_days = 5),
            std::slice::from_ref(&limit),
        ),
    );
    assert!(
        shown.notes.iter().any(|n| n
            == "The readings of the commit limit over 2.0 h could not be read: the size comes from the other readings \
                and may be too small."),
        "{:?}",
        shown.notes
    );
    let both = d4(
        Inv(Some(&s)),
        &with_not_read(
            memory_with(|m| m.peak_days = 1),
            &[not_read("mem.commit", "mem"), limit],
        ),
    );
    assert_eq!(both.state, State::InsufficientEvidence, "{}", both.summary);
    assert!(
        both.summary.starts_with(
            "The readings of the commit charge (the memory programs reserved) over 4.0 h and of the commit limit \
             over 2.0 h of the last 7 days could not be read"
        ),
        "{}",
        both.summary
    );
    assert_eq!(
        both.missing
            .iter()
            .filter(|m| m.starts_with("telemetry mem.commit"))
            .count(),
        2,
        "{:?}",
        both.missing
    );
}

/// Item 530 (BC-977): with the newest reading of the RAM not read, D4 sizes nothing (the RAM of an older reading may be
/// one Windows no longer sees); a store whose older RAM readings did not read has no such entry (the collector's).
#[test]
fn d4_with_the_newest_ram_reading_not_read_sizes_nothing() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let t = with_not_read(
        memory_with(|m| m.peak_days = 5),
        &[not_read("mem.total", "mem")],
    );
    let item = d4(Inv(Some(&s)), &t);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.summary
            .contains("the newest reading of the RAM Windows sees could not be read"),
        "{}",
        item.summary
    );
}

/// Review 530-tests-3: with the newest RAM reading not read, D4 still concludes what the RAM does not decide: a
/// pressure that does not recur often enough is information, without the RAM figure of an older reading; only the item
/// that would size the page file against the RAM concludes nothing. Before, the RAM sentence replaced both.
#[test]
fn d4_with_the_newest_ram_reading_not_read_keeps_what_the_ram_does_not_decide() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let rare = memory_with(|m| {
        m.peak_days = 5;
        m.detail.high_days.truncate(2);
        m.detail.episodes = EpisodeStats::of(&[(Timestamp::from_secs(NOW - 3_600), 20)]);
    });
    let intact = d4(Inv(Some(&s)), &rare);
    assert_eq!(intact.state, State::Ok, "{}", intact.summary);
    assert!(
        intact
            .summary
            .contains("the limit is the 61.6 GiB of RAM plus the page file"),
        "{}",
        intact.summary
    );
    let item = d4(
        Inv(Some(&s)),
        &with_not_read(rare, &[not_read("mem.total", "mem")]),
    );
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(
        item.summary.contains("not often enough for advice")
            && item
                .summary
                .contains("the limit is the RAM plus the page file")
            && !item.summary.contains("could not be read"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with("telemetry mem.total: 4.0 h of readings could not be read")),
        "{:?}",
        item.missing
    );
}

/// Item 530 (BC-977): with available-memory readings not read, the advised item never says that the RAM was not short;
/// the RAM's shortage stays a finding when the readings read show it.
#[test]
fn d4_with_available_readings_not_read_does_not_say_that_the_ram_was_not_short() {
    let s = pagefile("automatic", "?:\\pagefile.sys");
    let available = [not_read("mem.available", "mem")];
    let item = d4(
        Inv(Some(&s)),
        &with_not_read(memory_with(|m| m.peak_days = 5), &available),
    );
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.summary.contains(
            "Some readings of the available memory could not be read, so whether the RAM was short too is not known."
        ) && !item.summary.contains("stayed available"),
        "{}",
        item.summary
    );
    assert!(
        item.notes.iter().any(|n| n
            == "More RAM: no advice, since some readings of the available memory could not be read."),
        "{:?}",
        item.notes
    );
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value.ends_with("; 4.0 h of readings could not be read")),
        "{:?}",
        item.evidence
    );
    // The RAM short in the readings read stays a finding.
    let mut short = memory(81_940_000_000, 3_600, 7_200);
    if let Some(m) = short.memory.as_mut() {
        m.peak_days = 5;
    }
    let item = d4(Inv(Some(&s)), &with_not_read(short, &available));
    assert!(
        item.summary.contains("The RAM was short too"),
        "{}",
        item.summary
    );
}

/// Item 530 (BC-977): D2's note names the SoC voltage readings that could not be read, beside the peak of those read,
/// or instead of "not recorded yet" when none was read. Review 530-correctness-1: a peak within the limit in the
/// readings read is no "below the limit" (NotRead's contract), and a peak above it may be higher.
#[test]
fn d2_names_the_soc_voltage_readings_not_read() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let note = |t: &Telemetry| {
        d2(Inv(Some(&s)), &PlatformFacts::builtin(), today(), t)
            .notes
            .into_iter()
            .find(|n| n.contains("SoC voltage"))
            .expect("a SoC voltage note")
    };
    let unread = [not_read("cpu.voltage.soc", "cpu/pkg0")];
    assert_eq!(
        note(&with_soc(Some(&soc(1.03)))),
        "SoC voltage peak 1.03 V over 30 days, below the 1.30 V limit."
    );
    assert_eq!(
        note(&with_not_read(with_soc(Some(&soc(1.03))), &unread)),
        "SoC voltage peak 1.03 V over 30 days in the readings Perfy read, but the readings of 4.0 h could not be read, \
         so whether it stayed within the 1.30 V limit is not known (see the SoC voltage item)."
    );
    assert_eq!(
        note(&with_not_read(with_soc(Some(&soc(1.30))), &unread)),
        "SoC voltage peak 1.30 V over 30 days in the readings Perfy read, but the readings of 4.0 h could not be read, \
         so whether it stayed within the 1.30 V limit is not known (see the SoC voltage item)."
    );
    assert_eq!(
        note(&with_not_read(with_soc(Some(&soc(1.35))), &unread)),
        "SoC voltage peak 1.35 V over 30 days, above the 1.30 V limit (see the SoC voltage item). The SoC voltage \
         readings of 4.0 h could not be read, so the peak may be higher."
    );
    assert_eq!(
        note(&with_not_read(with_soc(None), &unread)),
        "The SoC voltage readings of 4.0 h could not be read (Ryzen Master SDK), so its peak is not known."
    );
}

/// Review 530-correctness-1 (BC-977, BC-3443): the SoC voltage item with readings of the window that could not be
/// read. A sustained excess the readings read show stays the Warning, and "back within the limit" (the last day read in
/// full: the collector passes no recent peak otherwise) stays information, each naming the readings not read. Otherwise
/// the item concludes nothing: a brief excess read is no "brief reading", and readings within the limit, or none read,
/// are no absent item.
#[test]
fn the_soc_voltage_item_states_no_absence_from_readings_not_read() {
    let inv = snap(&[("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")]);
    let unread = not_read("cpu.voltage.soc", "cpu/pkg0");
    let item = |s: Option<&SocVoltageSummary>| soc_alert(Inv(Some(&inv)), s, Some(&unread));
    let brief = SocVoltageSummary {
        sustained_minutes: 0,
        ..soc(1.35)
    };
    // Without readings not read: a brief excess is information, a peak within the limit no item.
    assert_eq!(soc_item(Some(&brief)).map(|i| i.state), Some(State::Ok));
    assert!(soc_item(Some(&soc(1.10))).is_none());
    // The sustained excess read: the Warning, with the readings not read named.
    let alert = item(Some(&soc(1.35))).expect("the alert");
    assert_eq!(
        (alert.state, alert.severity),
        (State::Alert, Severity::Warning)
    );
    assert!(
        alert.notes.iter().any(|n| n
            == "The SoC voltage readings of 4.0 h could not be read: the peak and the minutes above the limit are \
                those of the other readings."),
        "{:?}",
        alert.notes
    );
    assert!(
        alert.missing.iter().any(
            |m| m.starts_with("telemetry cpu.voltage.soc: 4.0 h of readings could not be read")
        ),
        "{:?}",
        alert.missing
    );
    // Back within the limit over a last day read in full: information.
    let back = SocVoltageSummary {
        recent_peak_volts: Some(1.10),
        ..soc(1.35)
    };
    assert_eq!(item(Some(&back)).map(|i| i.state), Some(State::Ok));
    // A brief excess read: whether it stayed above is not known.
    let not_known = item(Some(&brief)).expect("an item");
    assert_eq!(
        (not_known.state, not_known.confidence),
        (State::InsufficientEvidence, None)
    );
    assert!(
        not_known.summary.contains(
            "never for 10 s or more in a row in the readings Perfy read, but the readings of 4.0 h could not be \
             read, so whether it stayed above the limit that long in 2 separate minutes is not known."
        ) && !not_known.summary.contains("a brief reading"),
        "{}",
        not_known.summary
    );
    // Within the limit read, or no usable reading: an item, never none.
    let within = item(Some(&soc(1.10))).expect("an item");
    assert_eq!(within.state, State::InsufficientEvidence);
    assert!(
        within.summary.contains(
            "within the 1.30 V limit, but the readings of 4.0 h could not be read, so whether it went above the \
             limit is not known."
        ),
        "{}",
        within.summary
    );
    let none = item(None).expect("an item");
    assert_eq!(none.state, State::InsufficientEvidence);
    assert!(
        none.summary
            .starts_with("The SoC voltage readings of 4.0 h could not be read (Ryzen Master SDK)"),
        "{}",
        none.summary
    );
    // AMD's guidance is for AM5: another processor gets no item either way.
    let am4 = snap(&[("cpu.name", "AMD Ryzen 7 5800X3D 8-Core Processor")]);
    assert!(soc_alert(Inv(Some(&am4)), Some(&brief), Some(&unread)).is_none());
    for i in [&alert, &not_known, &within, &none] {
        for t in i.user_texts() {
            assert_eq!(
                crate::advice::words::problems(t),
                Vec::<String>::new(),
                "{t}"
            );
        }
    }
}

/// Review 530-correctness-1: with SoC voltage readings not read, whether the SoC voltage item would have given its
/// Warning is not known, so D2's speed step states the limit as it does after that Warning (REL-F14), without a
/// reading.
#[test]
fn d2s_speed_step_states_the_soc_limit_when_soc_readings_were_not_read() {
    let s = dimms("F5-6000J3040G32GX2-FX5", "4800 MT/s", 2);
    let first = |t: &Telemetry| {
        let item = d2(Inv(Some(&s)), &PlatformFacts::builtin(), today(), t);
        assert_eq!(item.state, State::Advised, "{}", item.summary);
        item.actions
            .into_iter()
            .find(|a| a.contains("in the BIOS"))
            .expect("the speed step")
    };
    let within = SocVoltageSummary {
        sustained_minutes: 0,
        ..soc(1.10)
    };
    assert!(!first(&with_soc(Some(&within))).contains("Keep the SoC voltage"));
    let step = first(&with_not_read(
        with_soc(Some(&within)),
        &[not_read("cpu.voltage.soc", "cpu/pkg0")],
    ));
    assert!(
        step.ends_with(
            " Keep the SoC voltage at or below 1.30 V, the limit of AMD's AM5 guidance: some of its readings could \
             not be read (see the SoC voltage item), so after this change check it in the BIOS and lower it by hand \
             if it is higher."
        ),
        "{step}"
    );
}

/// Item 530 (BC-977): D6 judges no link error count with readings that could not be read, unless the readings read
/// show its two rises: no "rose once", "has not risen" or "no SATA link error" for it; another disk keeps its verdict.
#[test]
fn d6_judges_no_count_with_readings_not_read() {
    let facts = PlatformFacts::builtin();
    let model = "WDC WD60EZAZ-00SF3B0";
    let unread = [not_read("disk.crc_errors", model)];
    // A stable count of an SMR disk, watched on the store read whole: the SMR finding stays, the count is not judged.
    let item = d6(
        Inv(None),
        &with_not_read(hdd(5, 5), &unread),
        &facts,
        today(),
    );
    assert_eq!(
        item.state,
        State::Watching { until: None },
        "{}",
        item.summary
    );
    assert!(
        item.notes.iter().any(|n| n
            == &format!(
                "The SATA link error count of {model} has readings that could not be read, so whether it rose is not \
                 known."
            )),
        "{:?}",
        item.notes
    );
    assert!(
        item.summary.contains("shingled") && !item.summary.contains("unchanged since"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with(&format!("telemetry disk.crc_errors of {model}: 4.0 h"))),
        "{:?}",
        item.missing
    );
    // Two rises in the readings read: still advised.
    let rising = d6(
        Inv(None),
        &with_not_read(hdd(5, 9), &unread),
        &facts,
        today(),
    );
    assert_eq!(rising.state, State::Advised, "{}", rising.summary);
    // No other verdict: insufficient evidence, never "no SATA link error".
    let alone = Telemetry {
        disks: vec![DiskSummary {
            model: "ST4000VN008-2DR166".to_owned(),
            protocol: DiskProtocol::Ata,
            crc_errors: None,
        }],
        ..Telemetry::default()
    };
    assert_eq!(
        d6(Inv(None), &alone, &facts, today()).state,
        State::Ok,
        "the store read whole"
    );
    let item = d6(
        Inv(None),
        &with_not_read(alone, &[not_read("disk.crc_errors", "ST4000VN008-2DR166")]),
        &facts,
        today(),
    );
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.confidence.is_none() && item.why.is_none());
}

/// Review 530-correctness-3: readings of the oldest kept blocks that could not be read (`NotRead::oldest`: the
/// collector passes such an entry for blocks before the first reading read, with readings read after them before the
/// window) change no rise of D6's window: the count is judged as without them, and only its oldest reading is named as
/// the oldest Perfy could read. An entry without the flag still leaves the count not judged.
#[test]
fn d6_judges_a_count_whose_oldest_readings_were_not_read() {
    let facts = PlatformFacts::builtin();
    let model = "WDC WD60EZAZ-00SF3B0";
    let oldest = NotRead {
        oldest: true,
        ..not_read("disk.crc_errors", model)
    };
    let intact = d6(Inv(None), &hdd(5, 5), &facts, today());
    let item = d6(
        Inv(None),
        &with_not_read(hdd(5, 5), std::slice::from_ref(&oldest)),
        &facts,
        today(),
    );
    assert_eq!(item.state, intact.state, "{}", item.summary);
    assert!(
        intact
            .summary
            .contains("unchanged since the oldest reading Perfy keeps"),
        "{}",
        intact.summary
    );
    assert!(
        item.summary.contains(&format!(
            "The SATA link error count of {model} is 5, unchanged since the oldest reading Perfy could read, on \
             {}: these errors happened before it (the older readings Perfy keeps could not be read).",
            Date::of(Timestamp::from_secs(NOW - 3 * 86_400))
        )) && !item.summary.contains("whether it rose is not known"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with(&format!("telemetry disk.crc_errors of {model}: 4.0 h"))),
        "{:?}",
        item.missing
    );
    // A count that rose twice in the window is advised either way.
    assert_eq!(
        d6(
            Inv(None),
            &with_not_read(hdd(5, 9), &[oldest]),
            &facts,
            today()
        )
        .state,
        State::Advised
    );
}

/// Item 530 (BC-977): D7 names no primary link when traffic readings could not be read (the collector passes them only
/// when another interface carried traffic too).
#[test]
fn d7_names_no_primary_link_with_traffic_readings_not_read() {
    assert_eq!(d7(&wifi(0, 0)).state, State::Ok);
    let item = d7(&with_not_read(wifi(0, 0), &[not_read("net.rx", "")]));
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.summary
            .contains("so the link with the most traffic is not known"),
        "{}",
        item.summary
    );
    // The signal's readings alone change nothing D7 concludes from.
    assert_eq!(
        d7(&with_not_read(wifi(0, 0), &[not_read("net.wifi.rssi", "")])).state,
        State::Ok
    );
}
