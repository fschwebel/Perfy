//! Tests of the settings file: round trips, every rejection class (AGENTS.md §15: no panic, defaults and a
//! reason), links and folders in place of the file, failed writes and the leftover of an interrupted write.

// The module's parser lints do not apply to its tests (indexing of generated buffers, arithmetic on constants);
// `set_readonly(false)` clears the Windows read-only attribute a test set.
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::permissions_set_readonly_false
)]

use super::*;
use perfy_store::retention::{grace_after_change, policy_in_force};
use perfy_testkit::{TestDir, check};
use std::process::{Command, Stdio};

/// 2026-11-08T00:00:00Z.
const NOW: Timestamp = Timestamp::from_secs(1_794_096_000);
const HOUR_US: i64 = 3_600_000_000;
const SID: &str = "S-1-5-21-1-2-3-1001";

fn at(offset_us: i64) -> Timestamp {
    Timestamp::from_micros(NOW.micros() + offset_us)
}

fn full() -> Settings {
    Settings {
        retention: Choice::OneWeek,
        grace: Some(PendingGrace {
            kept: Choice::TwoYears,
            not_before: at(12 * HOUR_US),
        }),
        recording: Recording::Stopped {
            since: at(-HOUR_US),
        },
        last_change: Some(LastChange {
            at: at(-HOUR_US),
            sid: SID.to_owned(),
        }),
    }
}

/// Writes `text` as the settings file, loads it, checks that the defaults are in effect and returns the reason.
fn rejected_bytes(label: &str, bytes: &[u8]) -> String {
    let dir = TestDir::new(label);
    std::fs::write(path(dir.path()), bytes).expect("write settings");
    let loaded = load(dir.path(), NOW);
    assert_eq!(
        loaded.settings,
        Settings::default(),
        "defaults after a rejection"
    );
    loaded.rejected.expect("the file is rejected")
}

fn rejected(label: &str, text: &str) -> String {
    rejected_bytes(label, text.as_bytes())
}

fn assert_contains(reason: &str, wanted: &str) {
    assert!(
        reason.contains(wanted),
        "{reason:?} does not contain {wanted:?}"
    );
}

/// `mklink /J link target` through System32's cmd.exe (a junction needs no privilege).
fn junction(link: &Path, target: &Path) {
    let system = std::env::var_os("SystemRoot").expect("SystemRoot");
    let status = Command::new(Path::new(&system).join("System32").join("cmd.exe"))
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(Stdio::null())
        .status()
        .expect("mklink");
    assert!(status.success(), "mklink /J failed");
}

// ---- Defaults, round trips and the format

#[test]
fn a_missing_file_gives_the_defaults_silently() {
    let dir = TestDir::new("settings-missing");
    let loaded = load(dir.path(), NOW);
    assert_eq!(
        loaded,
        Loaded {
            settings: Settings::default(),
            rejected: None,
            clock_behind: None,
            leftover: Leftover::None,
            kept_after_rejection: None,
        }
    );
}

#[test]
fn the_defaults_are_keep_summaries_and_recording_on() {
    let d = Settings::default();
    assert_eq!(
        (d.retention, d.grace, d.recording, d.last_change),
        (Choice::KeepSummaries, None, Recording::On, None)
    );
}

#[test]
fn every_choice_and_state_round_trips() {
    let dir = TestDir::new("settings-round-trip");
    let recordings = [
        Recording::On,
        Recording::Stopped {
            since: at(-HOUR_US),
        },
    ];
    // A grace is stored only while it keeps more than the choice (the store gives none otherwise).
    let graces = |retention: Choice, kept: Choice| {
        let longer = !policy_for(retention).keeps_at_least(&policy_for(kept));
        [
            None,
            longer.then_some(PendingGrace {
                kept,
                not_before: at(12 * HOUR_US),
            }),
        ]
    };
    let changes = [
        None,
        Some(LastChange {
            at: at(-1),
            sid: SID.to_owned(),
        }),
    ];
    let mut cases = 0;
    for &retention in Choice::all() {
        for &kept in Choice::all() {
            for grace in graces(retention, kept) {
                for recording in recordings {
                    for last_change in changes.clone() {
                        let s = Settings {
                            retention,
                            grace,
                            recording,
                            last_change,
                        };
                        write(dir.path(), &s, NOW).expect("write");
                        let loaded = load(dir.path(), NOW);
                        assert_eq!((loaded.settings, loaded.rejected), (listed(s), None));
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 7 * 7 * 2 * 2 * 2);
}

#[test]
fn the_written_file_matches_its_golden() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/settings-file.toml");
    perfy_testkit::golden::assert_text(&golden, &to_toml(&full(), NOW).expect("text"));
}

#[test]
fn writes_are_idempotent() {
    let dir = TestDir::new("settings-idempotent");
    write(dir.path(), &full(), NOW).expect("first write");
    let first = std::fs::read(path(dir.path())).expect("read");
    write(dir.path(), &full(), NOW).expect("second write");
    assert_eq!(std::fs::read(path(dir.path())).expect("read"), first);
}

#[test]
fn a_write_replaces_the_previous_settings_and_leaves_no_new_file() {
    let dir = TestDir::new("settings-replace");
    write(dir.path(), &full(), NOW).expect("first write");
    write(dir.path(), &Settings::default(), NOW).expect("second write");
    assert_eq!(load(dir.path(), NOW).settings, Settings::default());
    assert!(!dir.join(NEW_FILE_NAME).exists());
}

// ---- The store's policy and grace

#[test]
fn keep_summaries_is_the_policy_before_history_sizes() {
    assert_eq!(policy_for(Choice::KeepSummaries), JobPolicy::default());
}

/// Keep everything (DEC-193) is stored as code 7, read back, and gives the store a policy that keeps every tier.
#[test]
fn keep_everything_is_code_7_and_keeps_every_tier() {
    let dir = TestDir::new("settings-keep-everything");
    let s = Settings {
        retention: Choice::KeepEverything,
        ..Settings::default()
    };
    write(dir.path(), &s, NOW).expect("write");
    let text = std::fs::read_to_string(path(dir.path())).expect("read");
    assert!(text.contains("\nretention = 7\n"), "{text}");
    let loaded = load(dir.path(), NOW);
    assert_eq!((&loaded.settings, &loaded.rejected), (&s, &None));
    let p = loaded.settings.policy();
    assert_eq!((p.raw_days, p.l1_days, p.history_days), (None, None, None));
}

#[test]
fn each_policy_has_its_choices_tiers() {
    for &c in Choice::all() {
        let (p, t) = (policy_for(c), c.tiers());
        assert_eq!(
            (p.raw_days, p.l1_days, p.history_days),
            (t.raw_days, t.minute_days, t.rest_days),
            "{c:?}"
        );
    }
}

#[test]
fn choice_of_finds_each_choice_and_nothing_else() {
    for &c in Choice::all() {
        assert_eq!(choice_of(&policy_for(c)), Some(c));
    }
    let odd = JobPolicy {
        raw_days: Some(2),
        ..JobPolicy::default()
    };
    assert_eq!(choice_of(&odd), None);
}

#[test]
fn the_stored_grace_rebuilds_the_stores_grace() {
    let s = full();
    assert_eq!(
        s.grace(),
        Some(Grace {
            kept: policy_for(Choice::TwoYears),
            not_before: at(12 * HOUR_US),
        })
    );
    assert_eq!(s.policy(), policy_for(Choice::OneWeek));
}

/// Every grace the store computes from two changes between choices has a stored form that gives it back.
#[test]
fn every_grace_between_choices_survives_a_restart() {
    let not_before = at(12 * HOUR_US);
    for &a in Choice::all() {
        for &b in Choice::all() {
            for &c in Choice::all() {
                let first =
                    grace_after_change(&policy_for(a), None, &policy_for(b), not_before, NOW);
                let second = grace_after_change(
                    &policy_for(b),
                    first.as_ref(),
                    &policy_for(c),
                    not_before,
                    NOW,
                );
                for g in [first, second].into_iter().flatten() {
                    let stored = PendingGrace::from_grace(&g).expect("a choice's tiers");
                    assert_eq!(stored.to_grace(), g, "{a:?} {b:?} {c:?}");
                }
            }
        }
    }
}

// ---- Rejected contents: the defaults and a reason

#[test]
fn an_empty_file_is_rejected() {
    assert_contains(
        &rejected("settings-empty", ""),
        "`settings_version` is missing",
    );
}

#[test]
fn garbage_is_rejected_with_its_position() {
    let reason = rejected_bytes(
        "settings-garbage",
        b"settings_version = 1\n\x00\x01garbage{{\n",
    );
    assert_contains(&reason, "line 2, column 1");
}

#[test]
fn invalid_utf8_is_rejected() {
    let reason = rejected_bytes("settings-utf8", b"settings_version = 1\n# \xff\xfe\n");
    assert_contains(&reason, "invalid UTF-8");
}

#[test]
fn an_oversized_file_is_rejected_before_parsing() {
    let mut text = to_toml(&full(), NOW).expect("text");
    while text.len() <= MAX_BYTES {
        text.push_str("# padding padding padding padding padding padding\n");
    }
    assert_contains(
        &rejected("settings-oversized", &text),
        "larger than 4096 bytes",
    );
}

#[test]
fn a_duplicate_key_is_rejected() {
    let text = "settings_version = 1\nretention = 6\nrecording = true\nretention = 1\n";
    assert_contains(
        &rejected("settings-duplicate", text),
        "line 4, column 1: key `retention` is defined twice",
    );
}

#[test]
fn an_unknown_key_is_rejected() {
    let text = "settings_version = 1\nretention = 6\nrecording = true\nlevel = 1\n";
    assert_contains(
        &rejected("settings-unknown-key", text),
        "line 4, column 1: unknown key `level`",
    );
}

#[test]
fn a_table_is_rejected() {
    let text = "settings_version = 1\nretention = 6\nrecording = true\n[log]\n";
    assert_contains(&rejected("settings-table", text), "unknown table [log]");
}

#[test]
fn another_settings_version_is_rejected() {
    let text = "settings_version = 2\nretention = 6\nrecording = true\n";
    assert_contains(
        &rejected("settings-version", text),
        "`settings_version` must be 1, not 2",
    );
}

#[test]
fn choice_codes_outside_1_to_7_are_rejected() {
    for (code, label) in [
        ("0", "zero"),
        ("8", "eight"),
        ("-1", "negative"),
        ("256", "wide"),
    ] {
        let text = format!("settings_version = 1\nretention = {code}\nrecording = true\n");
        let reason = rejected(&format!("settings-code-{label}"), &text);
        assert_contains(&reason, "`retention` must be a choice code from 1 to 7");
    }
}

#[test]
fn a_choice_given_as_text_is_rejected() {
    let text = "settings_version = 1\nretention = \"all\"\nrecording = true\n";
    assert_contains(
        &rejected("settings-code-text", text),
        "`retention` must be an integer, not a string",
    );
}

#[test]
fn a_missing_retention_is_rejected() {
    let text = "settings_version = 1\nrecording = true\n";
    assert_contains(
        &rejected("settings-no-retention", text),
        "`retention` is missing",
    );
}

#[test]
fn a_stop_time_in_the_future_is_rejected() {
    let since = NOW.micros() + CLOCK_SLACK_US + 1;
    let text = format!(
        "settings_version = 1\nretention = 6\nrecording = false\nstopped_since_us = {since}\n"
    );
    assert_contains(
        &rejected("settings-future", &text),
        "`stopped_since_us` is 86400 s after the current time",
    );
}

/// Plan review 2026-11-09 §3.2: a clock more than a day behind the file's last change (a reset real-time clock)
/// keeps the file, with the reason: RS-4's defaults would turn a stopped recording back on.
#[test]
fn a_file_written_after_the_clocks_time_is_kept_with_the_reason() {
    let dir = TestDir::new("settings-clock-behind");
    let ahead = at(3 * 24 * HOUR_US);
    let s = Settings {
        retention: Choice::OneWeek,
        grace: Some(PendingGrace {
            kept: Choice::KeepSummaries,
            not_before: Timestamp::from_micros(ahead.micros() + 12 * HOUR_US),
        }),
        recording: Recording::Stopped { since: ahead },
        last_change: Some(LastChange {
            at: ahead,
            sid: SID.to_owned(),
        }),
    };
    write(dir.path(), &s, ahead).expect("write");
    let loaded = load(dir.path(), NOW);
    assert_eq!(
        (&loaded.settings, &loaded.rejected, loaded.valid_as_of(NOW)),
        (&s, &None, ahead)
    );
    assert_contains(
        &loaded.clock_behind.expect("the reason"),
        "more than a day behind the last change",
    );
}

/// A last change within the clock's slack does not excuse a stop time far ahead of it: the file is rejected.
#[test]
fn a_stop_far_after_the_last_change_is_still_rejected() {
    let since = NOW.micros() + 3 * CLOCK_SLACK_US;
    let changed = NOW.micros();
    let text = format!(
        "settings_version = 1\nretention = 6\nrecording = false\nstopped_since_us = {since}\n\
         changed_at_us = {changed}\nchanged_by = \"{SID}\"\n"
    );
    assert_contains(
        &rejected("settings-future-after-change", &text),
        "`stopped_since_us` is 259200 s after the current time",
    );
}

#[test]
fn a_stop_time_within_the_clock_slack_is_accepted() {
    let dir = TestDir::new("settings-slack");
    let since = at(CLOCK_SLACK_US);
    let s = Settings {
        recording: Recording::Stopped { since },
        ..Settings::default()
    };
    write(dir.path(), &s, NOW).expect("write");
    assert_eq!(load(dir.path(), NOW).settings, s);
}

#[test]
fn a_time_before_2000_is_rejected() {
    let text = "settings_version = 1\nretention = 6\nrecording = false\nstopped_since_us = 0\n";
    assert_contains(
        &rejected("settings-before-2000", text),
        "`stopped_since_us` must be a time between 2000-01-01 and 2200-01-01",
    );
}

#[test]
fn a_grace_ending_more_than_2_days_ahead_is_rejected() {
    let not_before = NOW.micros() + GRACE_AHEAD_MAX_US + 1;
    let text = format!(
        "settings_version = 1\nretention = 1\nrecording = true\ngrace_kept = 6\ngrace_not_before_us = {not_before}\n"
    );
    assert_contains(
        &rejected("settings-grace-far", &text),
        "`grace_not_before_us` is 172800 s after the current time",
    );
}

#[test]
fn a_stop_without_its_time_is_rejected() {
    let text = "settings_version = 1\nretention = 6\nrecording = false\n";
    assert_contains(
        &rejected("settings-stop-no-time", text),
        "`recording = false` without `stopped_since_us`",
    );
}

#[test]
fn a_stop_time_while_recording_is_rejected() {
    let since = NOW.micros();
    let text = format!(
        "settings_version = 1\nretention = 6\nrecording = true\nstopped_since_us = {since}\n"
    );
    assert_contains(
        &rejected("settings-on-with-time", &text),
        "`stopped_since_us` while `recording` is true",
    );
}

#[test]
fn half_a_grace_is_rejected() {
    let text = "settings_version = 1\nretention = 1\nrecording = true\ngrace_kept = 6\n";
    assert_contains(
        &rejected("settings-half-grace", text),
        "`grace_kept` without `grace_not_before_us`",
    );
}

#[test]
fn a_grace_keeping_nothing_more_than_the_choice_is_rejected() {
    let not_before = NOW.micros() + 12 * HOUR_US;
    let text = format!(
        "settings_version = 1\nretention = 5\nrecording = true\ngrace_kept = 4\ngrace_not_before_us = {not_before}\n"
    );
    assert_contains(
        &rejected("settings-grace-shorter", &text),
        "line 4, column 1: `grace_kept` keeps nothing more than `retention`",
    );
}

#[test]
fn a_grace_equal_to_the_choice_is_not_written() {
    let dir = TestDir::new("settings-grace-equal-write");
    let s = Settings {
        retention: Choice::OneMonth,
        grace: Some(PendingGrace {
            kept: Choice::OneMonth,
            not_before: at(12 * HOUR_US),
        }),
        ..Settings::default()
    };
    let e = write(dir.path(), &s, NOW).expect_err("refused");
    assert_contains(&e, "`grace_kept` keeps nothing more than `retention`");
    assert!(!path(dir.path()).exists());
}

/// The daily runs from now to two days after the grace's end, one per UTC day.
fn runs_until(not_before: Timestamp) -> impl Iterator<Item = Timestamp> {
    let end = not_before.micros() + GRACE_AHEAD_MAX_US;
    (0..)
        .map(|d| perfy_store::retention::scheduled_run(at(d * DAY_US)))
        .take_while(move |r| r.micros() <= end)
}

/// Section 3.1 of the plan: a restart within the grace rebuilds it, and the daily runs before its end keep what
/// the old choice kept; no run applies the shortening early.
#[test]
fn a_restart_within_the_grace_keeps_the_old_choice_until_its_end() {
    let dir = TestDir::new("settings-grace-restart");
    let not_before = at(12 * HOUR_US);
    // The listed choices: a stored 2 years is in force as 1 year + summaries forever (DEC-198, its own test).
    for &old in Choice::listed() {
        for &new in Choice::listed() {
            let Some(g) =
                grace_after_change(&policy_for(old), None, &policy_for(new), not_before, NOW)
            else {
                continue;
            };
            let s = Settings {
                retention: new,
                grace: PendingGrace::from_grace(&g),
                ..Settings::default()
            };
            write(dir.path(), &s, NOW).expect("write");
            // The restart: a later start within the grace reads the file back.
            let loaded = load(dir.path(), at(HOUR_US)).settings;
            for run in runs_until(not_before) {
                let in_force = policy_in_force(&loaded.policy(), loaded.grace().as_ref(), run);
                let expected = policy_in_force(&policy_for(new), Some(&g), run);
                assert_eq!(in_force, expected, "{old:?} -> {new:?} at {run:?}");
                if run < not_before {
                    assert!(
                        in_force.keeps_at_least(&policy_for(old)),
                        "{old:?} -> {new:?}: shortened early at {run:?}"
                    );
                }
            }
        }
    }
}

/// Section 3.1 of the plan: a file whose grace part is refused means no deletion, never "apply now". Each way of
/// breaking the grace of a shortening rejects the whole file, and the defaults then keep, at every daily run, at
/// least what the file's grace would have kept.
#[test]
fn a_refused_grace_part_never_deletes_earlier_than_the_file_intended() {
    let not_before = NOW.micros() + 12 * HOUR_US;
    let head = "settings_version = 1\nretention = 1\nrecording = true\n";
    let breakages = [
        ("half", "grace_kept = 6\n".to_owned()),
        (
            "other-half",
            format!("grace_not_before_us = {not_before}\n"),
        ),
        (
            "code",
            format!("grace_kept = 9\ngrace_not_before_us = {not_before}\n"),
        ),
        (
            "type",
            format!("grace_kept = \"6\"\ngrace_not_before_us = {not_before}\n"),
        ),
        (
            "far",
            format!(
                "grace_kept = 6\ngrace_not_before_us = {}\n",
                NOW.micros() + GRACE_AHEAD_MAX_US + 1
            ),
        ),
        (
            "negative",
            "grace_kept = 6\ngrace_not_before_us = -1\n".to_owned(),
        ),
        (
            "duplicate",
            format!("grace_kept = 6\ngrace_kept = 6\ngrace_not_before_us = {not_before}\n"),
        ),
        (
            "float",
            "grace_kept = 6\ngrace_not_before_us = 1.5\n".to_owned(),
        ),
    ];
    let intended = policy_for(Choice::KeepSummaries);
    for (label, grace) in breakages {
        let dir = TestDir::new(&format!("settings-grace-broken-{label}"));
        std::fs::write(path(dir.path()), format!("{head}{grace}")).expect("write");
        let loaded = load(dir.path(), NOW);
        assert!(loaded.rejected.is_some(), "{label}: accepted");
        let s = loaded.settings;
        for run in runs_until(Timestamp::from_micros(not_before)) {
            let in_force = policy_in_force(&s.policy(), s.grace().as_ref(), run);
            assert!(
                in_force.keeps_at_least(&intended),
                "{label}: deletes at {run:?}"
            );
        }
    }
}

/// The defaults keep every tier at least as long as any choice but Keep everything; for that one a rejected file
/// keeps what the store recorded ([`kept_after_rejection`], 206b), so with either a rejected file never deletes more
/// than the rejected file's own choice would have.
#[test]
fn the_defaults_or_the_stored_choice_keep_at_least_what_any_choice_keeps() {
    let defaults = Settings::default().retention;
    for &c in Choice::all() {
        let kept = kept_after_rejection(defaults, &[c.code()])
            .map_or_else(|| policy_for(defaults), policy_for);
        assert!(kept.keeps_at_least(&policy_for(c)), "{c:?}");
    }
}

/// 206b: after a rejected file the store keeps the longest recorded choice when it keeps more than the defaults;
/// unknown codes (a newer build's) are left out.
#[test]
fn a_rejected_file_keeps_the_longest_recorded_choice_beyond_the_defaults() {
    let d = Choice::KeepSummaries;
    assert_eq!(kept_after_rejection(d, &[]), None);
    assert_eq!(kept_after_rejection(d, &[1, 4, 6]), None);
    assert_eq!(
        kept_after_rejection(d, &[2, 7, 4]),
        Some(Choice::KeepEverything)
    );
    assert_eq!(kept_after_rejection(d, &[0, 9, 255]), None);
    assert_eq!(
        kept_after_rejection(Choice::OneDay, &[3, 9]),
        Some(Choice::OneMonth)
    );
}

#[test]
fn a_change_without_its_sid_is_rejected() {
    let changed = NOW.micros();
    let text = format!(
        "settings_version = 1\nretention = 6\nrecording = true\nchanged_at_us = {changed}\n"
    );
    assert_contains(
        &rejected("settings-change-no-sid", &text),
        "`changed_at_us` without `changed_by`",
    );
}

#[test]
fn a_caller_that_is_not_a_sid_is_rejected() {
    let changed = NOW.micros();
    let text = format!(
        "settings_version = 1\nretention = 6\nrecording = true\nchanged_at_us = {changed}\nchanged_by = \"Administrators\"\n"
    );
    assert_contains(
        &rejected("settings-bad-sid", &text),
        "`changed_by` must be a SID string",
    );
}

#[test]
fn a_rejection_names_the_file() {
    let dir = TestDir::new("settings-names-file");
    std::fs::write(path(dir.path()), "x").expect("write");
    let reason = load(dir.path(), NOW).rejected.expect("rejected");
    assert!(
        reason.starts_with(&path(dir.path()).display().to_string()),
        "{reason}"
    );
}

fn campaign(name: &str, cases: u64) {
    const PIECES: [&str; 22] = [
        "settings_version = 1\n",
        "retention = ",
        "recording = ",
        "stopped_since_us = ",
        "grace_kept = ",
        "grace_not_before_us = ",
        "changed_at_us = ",
        "changed_by = ",
        "\"S-1-5-21-1-2-3-1001\"",
        "1794096000000000",
        "1794139200000000",
        "6",
        "0",
        "true",
        "false",
        "\n",
        "\r\n",
        "# c\n",
        "[x]\n",
        "\"",
        "=",
        "\u{feff}",
    ];
    check(name, cases, |rng, _| {
        let bytes: Vec<u8> = match rng.below(3) {
            0 => (0..rng.below(24))
                .flat_map(|_| PIECES[rng.below(PIECES.len() as u64) as usize].bytes())
                .collect(),
            1 => {
                let mut t = to_toml(&full(), NOW).expect("text").into_bytes();
                let i = rng.below(t.len() as u64) as usize;
                t[i] = rng.next_u64() as u8;
                t
            }
            _ => {
                let len = rng.below(64) as usize;
                rng.bytes(len)
            }
        };
        match parse(&bytes, NOW) {
            Ok(s) => match to_toml(&s, NOW).map(|t| parse(t.as_bytes(), NOW)) {
                Ok(Ok(back)) if back == s => Ok(()),
                other => Err(format!("{bytes:?} -> {s:?} -> {other:?}")),
            },
            Err(_) => Ok(()),
        }
    });
}

/// No content panics; an accepted one is written back to the same settings.
#[test]
fn arbitrary_contents_never_panic_and_accepted_ones_round_trip() {
    campaign("settings-arbitrary", 100_000);
}

/// Slow tier: 10^6 cases, scaled by `PERFY_TEST_CASES_SCALE`.
#[test]
fn slow_arbitrary_settings_campaign() {
    campaign("settings-arbitrary-slow", 1_000_000);
}

/// A random valid time at most `ahead` after `now`, often at a bound.
fn random_time(rng: &mut perfy_testkit::Rng, now: Timestamp, ahead: i64) -> Timestamp {
    let lowest = perfy_store::query::QUERY_MIN.micros();
    let highest = (now.micros() + ahead).min(perfy_store::query::QUERY_MAX.micros());
    Timestamp::from_micros(match rng.below(4) {
        0 => lowest,
        1 => highest,
        _ => rng.range_i64(lowest, highest),
    })
}

/// Random valid settings read at `now`: any choice, a grace only with a kept choice longer than it, any valid
/// times and SID.
fn random_settings(rng: &mut perfy_testkit::Rng, now: Timestamp) -> Settings {
    // Every choice, Keep everything too (BC-3428: a count of 6 left out the seventh choice).
    let pick = |rng: &mut perfy_testkit::Rng| {
        Choice::all()[rng.below(Choice::all().len() as u64) as usize]
    };
    let retention = pick(rng);
    let kept = pick(rng);
    let longer = !policy_for(retention).keeps_at_least(&policy_for(kept));
    let grace = (longer && rng.chance(0.5)).then(|| PendingGrace {
        kept,
        not_before: random_time(rng, now, GRACE_AHEAD_MAX_US),
    });
    let recording = if rng.chance(0.5) {
        Recording::On
    } else {
        Recording::Stopped {
            since: random_time(rng, now, CLOCK_SLACK_US),
        }
    };
    let last_change = rng.chance(0.5).then(|| {
        let parts = 1 + rng.below(15);
        let sid = (0..parts).fold("S-1".to_owned(), |s, _| {
            format!("{s}-{}", rng.below(u64::from(u32::MAX) + 1))
        });
        LastChange {
            at: random_time(rng, now, CLOCK_SLACK_US),
            sid,
        }
    });
    Settings {
        retention,
        grace,
        recording,
        last_change,
    }
}

/// Any valid settings, written at any time between 2000 and 2200, read back unchanged.
#[test]
fn random_valid_settings_round_trip() {
    let lowest = perfy_store::query::QUERY_MIN.micros();
    let highest = perfy_store::query::QUERY_MAX.micros();
    check("settings-round-trip", 20_000, |rng, _| {
        let now = Timestamp::from_micros(rng.range_i64(lowest, highest));
        let s = random_settings(rng, now);
        let text = to_toml(&s, now).map_err(|e| format!("{s:?}: {e}"))?;
        match parse(text.as_bytes(), now) {
            Ok(back) if back == s => Ok(()),
            other => Err(format!("{s:?} -> {other:?}")),
        }
    });
}

/// The same through the files: `write` then `load` in one folder gives the settings written.
#[test]
fn random_valid_settings_written_then_loaded_are_unchanged() {
    let dir = TestDir::new("settings-random-files");
    check("settings-write-load", 300, |rng, _| {
        let s = random_settings(rng, NOW);
        write(dir.path(), &s, NOW).map_err(|e| format!("{s:?}: {e}"))?;
        let loaded = load(dir.path(), NOW);
        if (&loaded.settings, &loaded.rejected, &loaded.leftover)
            == (&listed(s.clone()), &None, &Leftover::None)
        {
            Ok(())
        } else {
            Err(format!("{s:?} -> {loaded:?}"))
        }
    });
}

// ---- Links and folders in place of the file

#[test]
fn a_folder_in_place_of_the_file_is_rejected() {
    let dir = TestDir::new("settings-folder");
    std::fs::create_dir(path(dir.path())).expect("folder");
    let loaded = load(dir.path(), NOW);
    assert_eq!(loaded.settings, Settings::default());
    assert_contains(
        &loaded.rejected.expect("rejected"),
        "the path is a directory",
    );
}

#[test]
fn a_junction_in_place_of_the_file_is_rejected() {
    let dir = TestDir::new("settings-junction");
    let target = dir.join("elsewhere");
    std::fs::create_dir(&target).expect("folder");
    junction(&path(dir.path()), &target);
    let loaded = load(dir.path(), NOW);
    assert_eq!(loaded.settings, Settings::default());
    assert_contains(&loaded.rejected.expect("rejected"), "reparse point");
}

#[test]
fn a_hard_link_in_place_of_the_file_is_rejected() {
    let dir = TestDir::new("settings-hard-link");
    let real = dir.join("real.toml");
    std::fs::write(&real, to_toml(&full(), NOW).expect("text")).expect("write");
    std::fs::hard_link(&real, path(dir.path())).expect("hard link");
    let loaded = load(dir.path(), NOW);
    assert_eq!(loaded.settings, Settings::default());
    assert_contains(&loaded.rejected.expect("rejected"), "2 links");
}

// ---- Failed writes

#[test]
fn a_failed_write_to_a_read_only_file_keeps_the_previous_settings() {
    let dir = TestDir::new("settings-read-only");
    write(dir.path(), &full(), NOW).expect("first write");
    let before = std::fs::read(path(dir.path())).expect("read");
    let mut perms = std::fs::metadata(path(dir.path()))
        .expect("meta")
        .permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(path(dir.path()), perms.clone()).expect("read-only");
    let result = write(dir.path(), &Settings::default(), NOW);
    let after = std::fs::read(path(dir.path())).expect("read");
    perms.set_readonly(false);
    std::fs::set_permissions(path(dir.path()), perms).expect("writable again");
    assert!(result.is_err(), "{result:?}");
    assert_eq!(after, before);
    assert!(!dir.join(NEW_FILE_NAME).exists());
}

#[test]
fn a_folder_in_the_way_fails_the_write() {
    let dir = TestDir::new("settings-folder-in-the-way");
    std::fs::create_dir(path(dir.path())).expect("folder");
    let e = write(dir.path(), &full(), NOW).expect_err("refused");
    assert_contains(&e, "cannot be replaced");
    assert!(!dir.join(NEW_FILE_NAME).exists());
}

#[test]
fn a_folder_with_content_as_new_file_fails_the_write_and_keeps_the_previous_settings() {
    let dir = TestDir::new("settings-new-folder");
    write(dir.path(), &full(), NOW).expect("first write");
    std::fs::create_dir(dir.join(NEW_FILE_NAME)).expect("folder");
    std::fs::write(dir.join(NEW_FILE_NAME).join("x"), "x").expect("content");
    let e = write(dir.path(), &Settings::default(), NOW).expect_err("refused");
    assert_contains(&e, "cannot be removed");
    assert_eq!(load(dir.path(), NOW).settings, full());
}

#[test]
fn invalid_settings_are_not_written() {
    let dir = TestDir::new("settings-invalid-write");
    write(dir.path(), &full(), NOW).expect("first write");
    let far = Settings {
        recording: Recording::Stopped {
            since: at(CLOCK_SLACK_US + 1),
        },
        ..Settings::default()
    };
    let e = write(dir.path(), &far, NOW).expect_err("refused");
    assert_contains(&e, "the settings are not valid");
    assert_eq!(load(dir.path(), NOW).settings, full());
}

// ---- The leftover of an interrupted write

#[test]
fn a_leftover_new_file_is_removed_and_not_read() {
    let dir = TestDir::new("settings-leftover");
    write(dir.path(), &Settings::default(), NOW).expect("write");
    std::fs::write(
        dir.join(NEW_FILE_NAME),
        to_toml(&full(), NOW).expect("text"),
    )
    .expect("leftover");
    let loaded = load(dir.path(), NOW);
    assert_eq!(
        (loaded.settings, loaded.leftover),
        (Settings::default(), Leftover::Removed)
    );
    assert!(!dir.join(NEW_FILE_NAME).exists());
}

#[test]
fn a_leftover_alone_is_not_settings() {
    let dir = TestDir::new("settings-leftover-alone");
    std::fs::write(
        dir.join(NEW_FILE_NAME),
        to_toml(&full(), NOW).expect("text"),
    )
    .expect("leftover");
    let loaded = load(dir.path(), NOW);
    assert_eq!(
        (loaded.settings, loaded.rejected, loaded.leftover),
        (Settings::default(), None, Leftover::Removed)
    );
}

#[test]
fn a_leftover_junction_is_removed_without_its_target() {
    let dir = TestDir::new("settings-leftover-junction");
    let target = dir.join("elsewhere");
    std::fs::create_dir(&target).expect("folder");
    std::fs::write(target.join("keep.txt"), "kept").expect("content");
    junction(&dir.join(NEW_FILE_NAME), &target);
    assert_eq!(load(dir.path(), NOW).leftover, Leftover::Removed);
    assert!(std::fs::symlink_metadata(dir.join(NEW_FILE_NAME)).is_err());
    assert_eq!(
        std::fs::read_to_string(target.join("keep.txt")).expect("target intact"),
        "kept"
    );
}

#[test]
fn a_write_replaces_a_leftover() {
    let dir = TestDir::new("settings-write-leftover");
    std::fs::write(dir.join(NEW_FILE_NAME), "partial").expect("leftover");
    write(dir.path(), &full(), NOW).expect("write");
    assert_eq!(load(dir.path(), NOW).settings, full());
}

/// DEC-198: a stored 2 years, retired from the list, is in force as 1 year + summaries forever (it keeps every tier at
/// least as long, so nothing is deleted); a grace that keeps no more than that ends, a longer one stays.
#[test]
fn a_stored_two_years_is_read_as_summaries_forever() {
    let stored = |grace: Option<Choice>| Settings {
        retention: Choice::TwoYears,
        grace: grace.map(|kept| PendingGrace {
            kept,
            not_before: NOW,
        }),
        ..Settings::default()
    };
    assert_eq!(listed(stored(None)).retention, Choice::KeepSummaries);
    assert_eq!(listed(stored(Some(Choice::KeepSummaries))).grace, None);
    assert_eq!(
        listed(stored(Some(Choice::KeepEverything)))
            .grace
            .map(|g| g.kept),
        Some(Choice::KeepEverything)
    );
    let other = Settings {
        retention: Choice::OneYear,
        ..Settings::default()
    };
    assert_eq!(listed(other.clone()), other);
}
