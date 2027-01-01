//! Behaviour tests of About and Settings through AccessKit, with the in-memory trace source, in dark and
//! light themes: source statuses with their reasons, the storage efficiency, and the Settings rows. The vendor-source
//! tests of Sensors are in ui_sensors.rs, the Compare tests in ui_compare.rs and the Advice tests in ui_advice.rs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};

#[test]
fn sensors_shows_each_source_status_with_its_reason() {
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![
            SourceEntry {
                source: perfy_model::identity::SourceName::new("pdh-cpu").expect("name"),
                status: SourceStatus::Ok,
            },
            SourceEntry {
                source: perfy_model::identity::SourceName::new("nvme").expect("name"),
                status: SourceStatus::Degraded {
                    reason: ReasonCode::Transient,
                    detail: "one read timed out".to_owned(),
                },
            },
            SourceEntry {
                source: perfy_model::identity::SourceName::new("emi").expect("name"),
                status: SourceStatus::Unavailable {
                    reason: ReasonCode::DriverNotRunning,
                    detail: "the energy meter driver is stopped".to_owned(),
                },
            },
            SourceEntry {
                source: perfy_model::identity::SourceName::new("rmsdk").expect("name"),
                status: SourceStatus::Disabled {
                    reason: ReasonCode::BuiltWithoutFeature,
                },
            },
        ],
    };
    let mut h = source_harness(trace_source().with_status(status), DARK);
    open(&mut h, "About");
    assert_eq!(value_of(&h, "pdh-cpu status"), "Ok");
    assert!(!has_value(&h, "pdh-cpu reason"));
    assert_eq!(value_of(&h, "pdh-cpu source"), "CPU counters");
    assert_eq!(
        value_of(&h, "pdh-cpu feeds"),
        "CPU load, utility, clocks and parking"
    );
    assert_eq!(value_of(&h, "nvme status"), "Degraded");
    assert_eq!(
        value_of(&h, "nvme reason"),
        "A read failed once; Perfy retries it. Technical detail: one read timed out"
    );
    assert_eq!(value_of(&h, "emi status"), "Failed");
    assert_eq!(
        value_of(&h, "emi reason"),
        "The driver it needs is not running, and Perfy never starts a driver itself; restarting Windows usually \
         starts it. Technical detail: the energy meter driver is stopped"
    );
    assert_eq!(value_of(&h, "rmsdk status"), "Off");
    assert_eq!(
        value_of(&h, "rmsdk reason"),
        "This build of Perfy does not include it."
    );
    assert_eq!(
        value_of(&h, "Sources summary"),
        "1 of 4 sources Ok; 1 is off"
    );
    assert!(value_of(&h, "Agent").starts_with("No Perfy agent in this session"));
}

#[test]
fn sensors_shows_the_storage_efficiency() {
    let trace = trace();
    let mut h = trace_harness(LIGHT);
    open(&mut h, "About");
    let samples: usize = trace.frames.iter().map(|f| f.samples.len()).sum();
    assert_eq!(
        value_of(&h, "Stored samples"),
        profile(LIGHT).number(samples as f64, 0)
    );
    // A recorded trace is not a database: no storage figures, shown as a dash rather than the trace file's size.
    assert_eq!(value_of(&h, "Bytes per sample"), "\u{2013}");
    assert_eq!(value_of(&h, "Database size"), "\u{2013}");
}

/// UIR-09: frames the window dropped behind the live data are a diagnostics line of About (DEC-212), not a side-bar
/// line.
#[test]
fn dropped_frames_show_in_about_not_in_the_side_bar() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        h.state_mut().model.lagged_frames = 3;
        h.run();
        assert!(!has_value(&h, "Live updates skipped"), "side bar on Now");
        open(&mut h, "About");
        assert_eq!(
            value_of(&h, "Live updates skipped"),
            "3 live updates on this connection (the window fell behind)"
        );
        // Stated once on the page: the health card keeps the configuration only.
        let health = value_of(&h, "Service settings file");
        assert!(!health.contains("frames"), "{health}");
    }
}

/// Item 623 (R-B-20, UIR-36): the developer pipe box of a debug build carries its caption's name, as the window's
/// other text boxes do; before, a screen reader met an unnamed edit box.
#[test]
fn the_developer_pipe_box_carries_its_caption_s_name() {
    use perfy::ui::source::session::InlineFeed;
    let app = perfy::ui::app::App::new(perfy::ui::app::AppConfig {
        feed: Box::new(InlineFeed::new(trace_source())),
        clock: std::sync::Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace()))),
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: DARK.theme,
            number_style: DARK.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: Some(Box::new(|_| Box::new(InlineFeed::new(trace_source())))),
    });
    let mut h = harness(app);
    h.run();
    open(&mut h, "About");
    assert!(
        h.query_by_role_and_label(
            eframe::egui::accesskit::Role::TextInput,
            "Console-host pipe:"
        )
        .is_some()
    );
}

/// Item 623 (R-B-17, UIR-36): every single-choice row of Settings' Appearance card and of Sessions & events is an
/// option row (one Tab stop, the arrow keys), exposed as a radio group named by its caption; Colour mode, Numbers,
/// Range and Workload were toggle buttons, a Tab stop each.
#[test]
fn single_choice_rows_are_radio_groups_in_both_themes() {
    use eframe::egui::accesskit::Role;
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Settings");
        for caption in ["Colour mode:", "Numbers:", "Text size:"] {
            assert!(
                h.query_by_role_and_label(Role::RadioGroup, caption)
                    .is_some(),
                "{caption}"
            );
        }
        open(&mut h, "Sessions & events");
        for caption in ["Range:", "Workload:"] {
            assert!(
                h.query_by_role_and_label(Role::RadioGroup, caption)
                    .is_some(),
                "{caption}"
            );
        }
    }
}

/// Item 623 (R-B-11): the power supply intro asks for what the card shows first, the certification, says that the
/// Rated power box will appear then, names the page Sessions & events as the side bar does, and puts what follows in
/// the future tense.
#[test]
fn the_power_supply_intro_asks_for_what_the_card_shows() {
    let intro = perfy::ui::pages::settings::POWER_INTRO;
    assert!(intro.contains("Choose its certification"), "{intro}");
    assert!(
        intro.contains("Rated power box that will then appear"),
        "{intro}"
    );
    assert!(
        intro.contains("Sessions & events will then show"),
        "{intro}"
    );
}

/// With no frame dropped, the diagnostics line says so.
#[test]
fn about_says_when_no_frame_was_dropped() {
    let mut h = trace_harness(DARK);
    open(&mut h, "About");
    assert_eq!(
        value_of(&h, "Live updates skipped"),
        "None on this connection"
    );
}

/// BC-137: the connection grid's cells grew with their text, so a long pipe name or owner SID pushed the values
/// past the right edge of the window. The connection is on About since DEC-212; Settings keeps the times and units.
#[test]
fn about_and_settings_fit_the_window_with_a_long_pipe_and_owner() {
    use perfy::ui::source::pipe::Endpoint;
    use perfy_ipc::client::{ExpectedOwner, ServerCheck, ServerPid};
    let endpoint = Endpoint {
        name: format!("perfy-test-{}", "0123456789abcdef".repeat(12)),
        check: ServerCheck {
            owner: ExpectedOwner::Sid(format!("S-1-5-80-{}", "1234567890-".repeat(16))),
            pid: ServerPid::Service("PerfyCollectorWithAVeryLongServiceName".repeat(3)),
        },
    };
    for look in [DARK, LIGHT] {
        let feed = Box::new(perfy::ui::source::session::InlineFeed::new(trace_source()));
        let mut h = harness(app(feed, look, None, Some(endpoint.clone())));
        h.run();
        for (page, names) in [
            (
                "About",
                &["Pipe", "Server check", "Service version", "Retention"][..],
            ),
            ("Settings", &["Times", "Units"][..]),
        ] {
            open(&mut h, page);
            for name in names {
                let right = h
                    .get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, name)
                    .rect()
                    .right();
                assert!(right <= SIZE[0], "{page}: {name} ends at {right}");
            }
        }
        open(&mut h, "About");
        assert!(value_of(&h, "Pipe").starts_with("perfy-test-"));
    }
}

/// UIR-35, UIF-49, LUI-62: Settings shows the zone by its display name with its offset, the units with memory in
/// IEC units; About lists both versions and protocols, the data folder, the retention and the database size.
#[test]
fn settings_shows_the_zone_and_units_and_about_lists_both_versions() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Settings");
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Times"),
            format!(
                "Local: Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna ({})",
                p.offset_label(last_tick(&trace()))
            )
        );
        assert_eq!(
            value_of(&h, "Units"),
            "SI, fixed (memory and VRAM in GiB and MiB, IEC)"
        );
        open(&mut h, "About");
        assert_eq!(
            value_of(&h, "Window version"),
            format!(
                "Perfy {}, build {}, protocol {}",
                perfy_model::build::version_text(),
                perfy_wire::BUILD_ID,
                perfy_wire::ui::PROTO_VERSION
            )
        );
        assert_eq!(
            value_of(&h, "Service version"),
            format!(
                "Perfy service, build {}, protocol {}",
                perfy_wire::BUILD_ID,
                perfy_wire::ui::PROTO_VERSION
            )
        );
        assert_eq!(value_of(&h, "Data folder"), "None (recorded trace)");
        assert!(value_of(&h, "Retention").starts_with("Per-second data 1 month"));
        // A recorded trace is not a database.
        assert_eq!(value_of(&h, "Database size"), "\u{2013}");
    }
}

/// UIR-24 (UIR-D6), LUI-62: the units are visible rows, not a hover text: clocks read in GHz, MHz below 1 GHz and in
/// the per-core table, and short durations in µs; in both themes.
#[test]
fn the_units_rows_name_ghz_clocks_and_microsecond_durations_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Settings");
        assert_eq!(
            value_of(&h, "Unit: Clock"),
            "GHz, MHz below 1 GHz and in the per-core table"
        );
        assert!(
            value_of(&h, "Unit: Duration").starts_with("ms, µs below 1 ms, s from 1 s")
                // LA-29: the hours and days the pages write ("4 h 00 min", "1 d 03 h").
                && value_of(&h, "Unit: Duration").ends_with("h and min from 1 h, d and h from 1 d"),
            "{}",
            value_of(&h, "Unit: Duration")
        );
        assert!(!has_value(&h, "Units and times"));
    }
}

/// Item 27: a Changelog button in About opens the changelog compiled into the window, newest first, one named
/// value per entry and per change, and closes it again, in both themes.
#[test]
fn about_opens_the_in_app_changelog_newest_first() {
    let entries = perfy::ui::changelog::entries();
    assert!(!entries.is_empty());
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "About");
        tall(&mut h);
        assert!(!has_value(&h, "Changelog entry 1"), "closed at first");
        h.get_by_label("Changelog").click();
        h.run();
        for (n, entry) in entries.iter().enumerate().take(2) {
            assert_eq!(
                value_of(&h, &format!("Changelog entry {}", n + 1)),
                entry.heading()
            );
        }
        let first = entries
            .first()
            .and_then(|e| e.bullets.first())
            .expect("a change");
        assert_eq!(
            value_of(&h, "Changelog entry 1 item 1"),
            format!("\u{2022} {first}")
        );
        h.get_by_label("Hide changelog").click();
        h.run();
        assert!(!has_value(&h, "Changelog entry 1"), "closed again");
    }
}

/// ABOUT-UNRELEASED: About's changelog lists no empty "Unreleased" section (the "- Nothing yet." placeholder between
/// two releases), keeps one that holds changes, and always lists the releases.
#[test]
fn about_hides_an_unreleased_section_without_a_change() {
    use egui_kittest::Harness;
    use perfy::ui::changelog::{parse, shown};
    let released = "## 0.2.0 - 2026-10-20\n\n- One.\n- Two.\n- Three.\n";
    let headings = |text: &str| -> Vec<String> {
        let entries = shown(parse(text));
        let mut h = Harness::new_ui(|ui| perfy::ui::pages::about::changelog_entries(ui, &entries));
        h.run();
        (1..4)
            .filter_map(|n| {
                h.query_by_role_and_label(
                    eframe::egui::accesskit::Role::Unknown,
                    &format!("Changelog entry {n}"),
                )
                .and_then(|node| node.value())
            })
            .collect()
    };
    let placeholder = format!("# Changelog\n\n## Unreleased\n\n- Nothing yet.\n\n{released}");
    assert_eq!(headings(&placeholder), ["0.2.0 - 2026-10-20"]);
    let changes = format!("# Changelog\n\n## Unreleased\n\n- A change.\n\n{released}");
    assert_eq!(headings(&changes), ["Unreleased", "0.2.0 - 2026-10-20"]);
}

/// The licence of the repository root, as the tests read it (not through the window's copy).
const LICENCE_FILE: &str = include_str!("../../../LICENSE");

/// The words of `text`, in order.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

/// DEC-155 (the Appropriate Legal Notices of GPL-3.0 sections 0 and 5(d)): About states the copyright notice, that
/// Perfy may be redistributed under the GNU GPL version 3 or later and comes with no warranty; its Licence button
/// opens the full text compiled into the window, every word of the repository's LICENSE file in its order, and
/// closes it again, in both themes.
#[test]
fn about_states_the_licence_notices_and_opens_the_full_licence() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "About");
        tall(&mut h);
        assert_eq!(
            value_of(&h, "Copyright"),
            "Copyright (C) 2026 the Perfy authors"
        );
        let notice = value_of(&h, "Licence notice");
        for part in [
            "you can redistribute it and/or modify it",
            "GNU General Public License, version 3 or (at your option) any later version",
            "absolutely no warranty",
            "The Licence button below shows the full text",
        ] {
            assert!(notice.contains(part), "{part:?} in {notice:?}");
        }
        assert!(!has_value(&h, "Licence paragraph 1"), "closed at first");
        h.get_by_label("Licence").click();
        h.run();
        assert_eq!(
            value_of(&h, "Licence paragraph 1"),
            "GNU GENERAL PUBLIC LICENSE Version 3, 29 June 2007"
        );
        let shown: Vec<String> = (1..)
            .map(|n| format!("Licence paragraph {n}"))
            .map_while(|name| has_value(&h, &name).then(|| value_of(&h, &name)))
            .collect();
        assert_eq!(words(&shown.join(" ")), words(LICENCE_FILE));
        h.get_by_label("Hide licence").click();
        h.run();
        assert!(!has_value(&h, "Licence paragraph 1"), "closed again");
    }
}

/// DEC-174: About names the Inter font and the Lucide icons with their copyright lines, and its Font licences
/// button opens both licence texts, every word of the committed files in their order, and closes them again.
#[test]
fn about_names_the_fonts_and_opens_their_licences() {
    const INTER: &str = include_str!("../../../assets/fonts/Inter-LICENSE.txt");
    const LUCIDE: &str = include_str!("../../../assets/fonts/Lucide-LICENSE.txt");
    let mut h = trace_harness(DARK);
    open(&mut h, "About");
    tall(&mut h);
    let line = perfy::ui::pages::about::THIRD_PARTY;
    for part in [
        "Copyright 2016 The Inter Project Authors, under OFL-1.1",
        "Copyright 2026 Lucide Icons and Contributors, under ISC",
        "Cole Bemis under MIT",
    ] {
        assert!(line.contains(part), "{part:?}");
    }
    assert!(h.query_by_label(line).is_some(), "the line is shown");
    assert!(
        !has_value(&h, "Font licence paragraph 1"),
        "closed at first"
    );
    h.get_by_label("Font licences").click();
    h.run();
    let shown: Vec<String> = (1..)
        .map(|n| format!("Font licence paragraph {n}"))
        .map_while(|name| has_value(&h, &name).then(|| value_of(&h, &name)))
        .collect();
    assert_eq!(words(&shown.join(" ")), words(&format!("{INTER} {LUCIDE}")));
    h.get_by_label("Hide font licences").click();
    h.run();
    assert!(!has_value(&h, "Font licence paragraph 1"), "closed again");
}

/// The third-party notices of the repository root, as the tests read them (not through the window's copy).
const NOTICES_FILE: &str = include_str!("../../../THIRD-PARTY-NOTICES.txt");

/// The rows of the opened third-party notices that are in the tree: their numbers and texts, in order.
fn notice_rows(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> Vec<(usize, String)> {
    let mut rows: Vec<(usize, String)> = h
        .query_all_by(|n| {
            n.label()
                .is_some_and(|l| l.starts_with("Third-party notices line "))
        })
        .filter_map(|n| {
            let name = n.accesskit_node().label()?;
            let number = name.rsplit(' ').next()?.parse().ok()?;
            Some((number, n.value()?))
        })
        .collect();
    rows.sort();
    rows
}

/// Item 713: the Third-party notices button of About opens the notices compiled into the window, every word of the
/// repository's file but its rules, in their order, and closes them again, in both themes.
#[test]
fn about_opens_the_third_party_notices() {
    let is_rule = |l: &str| l.len() == 80 && (l == "=".repeat(80) || l == "-".repeat(80));
    let file: Vec<&str> = NOTICES_FILE.lines().filter(|l| !is_rule(l)).collect();
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "About");
        tall(&mut h);
        assert!(notice_rows(&h).is_empty(), "closed at first");
        h.get_by_label("Third-party notices").click();
        // High enough for all the rows: only those in view are in the tree.
        h.set_size(eframe::egui::vec2(SIZE[0], 120_000.0));
        h.run();
        let shown: Vec<String> = notice_rows(&h).into_iter().map(|(_, text)| text).collect();
        assert_eq!(words(&shown.join(" ")), words(&file.join("\n")));
        tall(&mut h);
        h.get_by_label("Hide third-party notices").click();
        h.run();
        assert!(notice_rows(&h).is_empty(), "closed again");
    }
}

/// Item 713: the opened notices name a work of each licence the package holds, with that licence under its name.
#[test]
fn the_third_party_notices_name_a_work_of_each_licence() {
    let mut h = trace_harness(DARK);
    open(&mut h, "About");
    tall(&mut h);
    h.get_by_label("Third-party notices").click();
    h.set_size(eframe::egui::vec2(SIZE[0], 120_000.0));
    h.run();
    let rows: Vec<String> = notice_rows(&h).into_iter().map(|(_, text)| text).collect();
    for (work, licence) in [
        ("egui ", "MIT"),
        ("accesskit ", "Apache-2.0"),
        ("libloading ", "ISC"),
        ("moxcms ", "BSD-3-Clause"),
        ("foldhash ", "Zlib"),
        ("error-code ", "BSL-1.0"),
        ("unicode-ident ", "Unicode-3.0"),
        ("Inter (font) ", "OFL-1.1"),
        ("Ubuntu", "Ubuntu-font-1.0"),
        ("PawnIO modules ", "LGPL-2.1-or-later"),
        ("SQLite ", "public domain"),
    ] {
        let named = rows.windows(2).any(|w| {
            w[0].starts_with(work) && w[1].starts_with("Licence: ") && w[1].contains(licence)
        });
        assert!(named, "{work}under {licence}");
    }
}

/// Item 713: a pass lays out the rows in view only, whatever the length of the notices: at the bottom of their first
/// screen, a few dozen of more than a thousand, each on a line of its own.
#[test]
fn only_the_visible_rows_of_the_third_party_notices_are_drawn() {
    let mut h = trace_harness(DARK);
    open(&mut h, "About");
    h.get_by_label("Third-party notices").scroll_to_me();
    h.run();
    h.get_by_label("Third-party notices").click();
    h.run();
    for to in ["Hide third-party notices", "Font licences"] {
        h.get_by_label(to).scroll_to_me();
        h.run();
        let rows = notice_rows(&h);
        assert!(
            (1..=60).contains(&rows.len()),
            "{} rows at {to:?}",
            rows.len()
        );
    }
    let last = notice_rows(&h).last().map_or(0, |(n, _)| *n);
    assert!(last > 1_000, "{last} rows in all");
}

/// An empty licence (a build without the text, never the case for the compiled one) says so instead of drawing
/// nothing; one paragraph is one named value.
#[test]
fn the_licence_text_draws_any_paragraph_list() {
    use egui_kittest::Harness;
    use perfy::ui::licence::paragraphs;
    let named = |text: &str| -> Vec<(String, String)> {
        let list = paragraphs(text);
        let mut h = Harness::new_ui(|ui| perfy::ui::pages::about::licence_text(ui, &list));
        h.run();
        ["Licence text", "Licence paragraph 1", "Licence paragraph 2"]
            .into_iter()
            .filter_map(|name| {
                h.query_by_role_and_label(eframe::egui::accesskit::Role::Unknown, name)
                    .and_then(|node| node.value())
                    .map(|v| (name.to_owned(), v))
            })
            .collect()
    };
    assert_eq!(
        named(""),
        [("Licence text".to_owned(), "Not in this build".to_owned())]
    );
    assert_eq!(
        named("          Title\n\n    a) An item\n    on two lines.\n"),
        [
            ("Licence paragraph 1".to_owned(), "Title".to_owned()),
            (
                "Licence paragraph 2".to_owned(),
                "a) An item on two lines.".to_owned()
            )
        ]
    );
}

/// DEC-212: Settings keeps the choices (Appearance, Power supply, Units and time, History and recording) and no
/// longer shows the versions, the connection, the diagnostics or the installation, which About shows, below Settings
/// in the side bar; in both themes.
#[test]
fn settings_keeps_the_choices_and_about_takes_the_technical_cards() {
    let moved = [
        "Card: Version and licence",
        "Card: Connection",
        "Card: Diagnostics",
        "Card: Installation",
    ];
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Settings");
        tall(&mut h);
        for name in ["Preferences saved", "Times", "Units"] {
            assert!(has_value(&h, name), "Settings: {name}");
        }
        for name in ["Pipe", "Window version", "Live updates skipped"] {
            assert!(!has_value(&h, name), "Settings still shows {name}");
        }
        for card in moved {
            assert!(
                h.query_by_label(card).is_none(),
                "Settings still shows {card}"
            );
        }
        assert!(
            h.query_by_label(perfy::ui::pages::about::CHANGE_COMPONENTS)
                .is_none(),
            "Settings still shows Change components"
        );
        open(&mut h, "About");
        tall(&mut h);
        for card in moved {
            assert!(h.query_by_label(card).is_some(), "About lacks {card}");
        }
        for name in [
            "Pipe",
            "Window version",
            "Live updates skipped",
            "Health collector",
        ] {
            assert!(has_value(&h, name), "About: {name}");
        }
        assert!(!has_value(&h, "Times"), "About shows the times of Settings");
    }
}
