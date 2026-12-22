//! History and recording (#87, #88; DEC-183 to DEC-185, DEC-193): Settings' card, its confirmations and the banner
//! of every page, driven through AccessKit over the in-memory source, whose settings answers go through the wire
//! codec as the pipe client decodes them (`perfy::ui::source::trace_settings`). Covered: the size and tiers of each
//! choice, Cancel sends nothing, a shortening is confirmed and then pending with Undo, a longer choice is sent at
//! once, Everything forever with its growth warning and the confirmed shortening from it, the stop is confirmed and
//! every page shows the banner, the agent starts after recording is turned on (RS-5), an older
//! service and a service that does not serve the settings yet get one sentence and nothing to click, absurd answers
//! (huge sizes, no measured day, a deletion due in the past, an unknown choice code, a hostile file error) are
//! drawn, and the gap of a stop is named on Measurements and Bottlenecks. In the dark, light and auto themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, Page};
use perfy::ui::format::NumberStyle;
use perfy::ui::local::FixedLocal;
use perfy::ui::pages::recording::{
    BANNER_NAME, BASIS_NAME, CANCEL, CONFIRM_NAME, CONFIRM_STOP, FILE_PROBLEM_NAME, OPEN_SETTINGS,
    PENDING_NAME, RECORDING_NAME, START, STATE_NAME, STOP, shorten_button, size_name, undo_button,
    warning_name,
};
use perfy::ui::source::pipe::Endpoint;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy_model::retention::Choice;
use perfy_model::time::Timestamp;
use perfy_wire::settings::{MeasuredProfile, PendingChange, Recording, SettingsReply};
use perfy_wire::ui::{ErrorCode, Gap, GapReason, Reply, Request, ServerMessage};
use std::sync::{Arc, Mutex};

const AUTO: Look = Look {
    theme: egui::ThemePreference::System,
    numbers: NumberStyle::Comma,
};

/// The options document's profile (§2) as the service sends it, on a PC on all day: 27.05 MB of raw data, 1.8 MB
/// of minute rollups and 0.15 MB of the rest per recorded day, overhead 1.13, measured over 15 days.
fn measured() -> MeasuredProfile {
    MeasuredProfile {
        raw_bytes_per_day: Some(27_050_000),
        minute_bytes_per_day: Some(1_800_000),
        hour_bytes_per_day: Some(100_000),
        rest_bytes_per_day: Some(50_000),
        overhead_permille: Some(1130),
        recording_permille: Some(1000),
        observed_days: 15,
    }
}

fn reply(choice: Choice, recording: Recording) -> SettingsReply {
    SettingsReply {
        choice,
        pending: None,
        recording,
        error: None,
        profile: measured(),
    }
}

/// An hour before the trace's end, which is the harness's clock.
fn an_hour_ago() -> Timestamp {
    Timestamp::from_micros(last_tick(&trace()).micros() - 3_600_000_000)
}

/// A number as `look` writes it ("1.8" with a point, "1,8" with a comma).
fn num(look: Look, text: &str) -> String {
    match look.numbers {
        NumberStyle::Comma => text.replace('.', ","),
        _ => text.to_owned(),
    }
}

/// The changes that reached the service (the `Settings` reads left out).
fn changes(sent: &Arc<Mutex<Vec<Request>>>) -> Vec<Request> {
    sent.lock()
        .expect("log")
        .iter()
        .filter(|r| !matches!(r, Request::Settings))
        .cloned()
        .collect()
}

/// A harness on Settings over `source`; its log of the settings requests that reached the service.
fn settings_harness(
    source: TraceSource,
    look: Look,
) -> (Harness<'static, App>, Arc<Mutex<Vec<Request>>>) {
    let sent = source.settings_sent();
    let mut h = source_harness(source, look);
    open(&mut h, "Settings");
    h.run();
    (h, sent)
}

/// The Retention row of About's versions (DEC-212: the versions moved there from Settings), read from About; the
/// harness is back on Settings afterwards.
fn retention(h: &mut Harness<'static, App>) -> String {
    open(h, "About");
    let text = value_of(h, "Retention");
    open(h, "Settings");
    text
}

fn state_line(h: &Harness<'static, App>) -> String {
    value_of(h, STATE_NAME)
}

fn no_choice_and_no_button(h: &Harness<'static, App>) {
    for label in [
        "1 day",
        "1 week",
        "1 year + summaries forever (default)",
        "Everything forever",
        STOP,
        START,
    ] {
        assert!(
            h.query_by_label(label).is_none(),
            "{label} is offered without settings"
        );
    }
}

#[test]
fn each_choice_states_the_size_its_history_reaches_in_every_theme() {
    for look in [DARK, LIGHT, AUTO] {
        let (h, _) = settings_harness(
            trace_source().with_settings(reply(Choice::KeepSummaries, Recording::On)),
            look,
        );
        let sizes: Vec<String> = Choice::listed()
            .iter()
            .map(|&c| value_of(&h, &size_name(c)))
            .collect();
        let want: Vec<String> = [
            "about 33 MB after 1 day (all data 1 day)",
            "about 230 MB after 1 week (all data 1 week)",
            "about 980 MB after 1 month (all data 1 month)",
            "about 1.7 GB after 1 year (per-second data 1 month, summaries and events 1 year)",
            "about 1.7 GB after 1 year (per-second data 1 month, minute summaries 1 year), then about 62 MB more \
             each year (hourly summaries and events)",
            "about 12 GB after 1 year, then about 12 GB more each year (everything is kept)",
        ]
        .iter()
        .map(|s| {
            num(look, s)
                .replace(" MB", "\u{a0}MB")
                .replace(" GB", "\u{a0}GB")
        })
        .collect();
        assert_eq!(sizes, want);
        assert!(
            value_of(&h, BASIS_NAME).contains("15 recorded days"),
            "{}",
            value_of(&h, BASIS_NAME)
        );
        // S10 detail 3: 1 year + summaries forever takes nothing away, so no warning under the list, not even for the shorter
        // choices.
        for &choice in Choice::all() {
            assert!(!has_value(&h, &warning_name(choice)), "{choice:?}");
        }
        assert_eq!(value_of(&h, RECORDING_NAME), "On");
        assert!(h.state().page_fault(Page::Settings).is_none());
    }
}

#[test]
fn cancel_sends_nothing_and_a_confirmed_shortening_is_pending_with_undo() {
    for look in [DARK, LIGHT] {
        let (mut h, sent) = settings_harness(
            trace_source().with_settings(reply(Choice::KeepSummaries, Recording::On)),
            look,
        );
        click_in_view(&mut h, "1 week");
        let question = value_of(&h, CONFIRM_NAME);
        assert!(
            question.starts_with("Shorten the history from 1 year + summaries forever to 1 week?"),
            "{question}"
        );
        assert!(
            question.contains("per-second data older than 1 week"),
            "{question}"
        );
        assert!(
            question.contains("Compare: both windows must lie in the last 1 week"),
            "{question}"
        );
        click_in_view(&mut h, CANCEL);
        assert!(!has_value(&h, CONFIRM_NAME), "Cancel closes the question");
        assert_eq!(
            changes(&sent),
            Vec::<Request>::new(),
            "nothing sent on Cancel"
        );

        click_in_view(&mut h, "1 week");
        click_in_view(&mut h, &shorten_button(Choice::OneWeek));
        assert_eq!(
            changes(&sent),
            [Request::SetRetention {
                choice: Choice::OneWeek
            }]
        );
        let pending = value_of(&h, PENDING_NAME);
        assert!(
            pending.starts_with(
                "The history is being shortened from 1 year + summaries forever to 1 week."
            ),
            "{pending}"
        );
        assert!(pending.contains("Nothing is deleted before"), "{pending}");
        assert!(pending.contains("per-second data before"), "{pending}");

        click_in_view(&mut h, &undo_button(Choice::KeepSummaries));
        assert_eq!(
            changes(&sent).last(),
            Some(&Request::SetRetention {
                choice: Choice::KeepSummaries
            })
        );
        assert!(!has_value(&h, PENDING_NAME), "Undo ends the grace");
        assert!(retention(&mut h).starts_with("1 year + summaries forever: "));
    }
}

#[test]
fn a_longer_choice_is_sent_without_a_question() {
    let (mut h, sent) = settings_harness(
        trace_source().with_settings(reply(Choice::OneWeek, Recording::On)),
        DARK,
    );
    // DEC-198: 2 years is no longer listed.
    assert!(h.query_by_label("2 years").is_none());
    click_in_view(&mut h, "1 year");
    assert!(!has_value(&h, CONFIRM_NAME));
    assert_eq!(
        changes(&sent),
        [Request::SetRetention {
            choice: Choice::OneYear
        }]
    );
    assert!(retention(&mut h).starts_with("1 year: "));
}

/// DEC-193: Everything forever, last in the list, is sent at once from 1 year + summaries forever; once in force it warns that
/// disk use grows without bound, with the yearly figure, and About's versions name every tier as kept.
#[test]
fn keep_everything_is_sent_at_once_and_warns_of_its_growth() {
    for look in [DARK, LIGHT, AUTO] {
        let (mut h, sent) = settings_harness(
            trace_source().with_settings(reply(Choice::KeepSummaries, Recording::On)),
            look,
        );
        click_in_view(&mut h, "Everything forever");
        assert!(!has_value(&h, CONFIRM_NAME));
        assert_eq!(
            changes(&sent),
            [Request::SetRetention {
                choice: Choice::KeepEverything
            }]
        );
        assert_eq!(
            value_of(&h, &warning_name(Choice::KeepEverything)),
            "With Everything forever: disk use grows without bound, about 12\u{a0}GB more each year"
        );
        let kept = retention(&mut h);
        assert!(kept.starts_with("Everything forever: "), "{kept}");
        assert!(h.state().page_fault(Page::Settings).is_none());
    }
}

/// DEC-193: moving from Everything forever to a shorter choice deletes data, so it opens the shortening confirmation,
/// which names the raw samples and minute rollups it deletes; once confirmed it is pending with Undo back to Keep
/// everything.
#[test]
fn a_shortening_from_keep_everything_is_confirmed_and_can_be_undone() {
    for look in [DARK, LIGHT] {
        let (mut h, sent) = settings_harness(
            trace_source().with_settings(reply(Choice::KeepEverything, Recording::On)),
            look,
        );
        click_in_view(&mut h, "1 year + summaries forever (default)");
        let question = value_of(&h, CONFIRM_NAME);
        assert!(
            question.starts_with(
                "Shorten the history from Everything forever to 1 year + summaries forever?"
            ),
            "{question}"
        );
        assert!(
            question.contains(
                "deletes per-second data older than 1 month and minute summaries older than 1 year."
            ),
            "{question}"
        );
        click_in_view(&mut h, CANCEL);
        assert!(changes(&sent).is_empty(), "nothing sent on Cancel");

        click_in_view(&mut h, "1 year + summaries forever (default)");
        click_in_view(&mut h, &shorten_button(Choice::KeepSummaries));
        assert_eq!(
            changes(&sent),
            [Request::SetRetention {
                choice: Choice::KeepSummaries
            }]
        );
        let pending = value_of(&h, PENDING_NAME);
        assert!(
            pending.starts_with(
                "The history is being shortened from Everything forever to 1 year + summaries forever."
            ),
            "{pending}"
        );
        assert!(
            pending.contains("per-second data before")
                && pending.contains("minute summaries before"),
            "{pending}"
        );
        assert!(!pending.contains("hourly rollups"), "{pending}");
        click_in_view(&mut h, &undo_button(Choice::KeepEverything));
        assert_eq!(
            changes(&sent).last(),
            Some(&Request::SetRetention {
                choice: Choice::KeepEverything
            })
        );
        assert!(!has_value(&h, PENDING_NAME), "Undo ends the grace");
    }
}

#[test]
fn the_stop_is_confirmed_and_every_page_shows_the_banner_until_recording_is_on() {
    for look in [DARK, LIGHT, AUTO] {
        let source = trace_source().with_settings(reply(Choice::KeepSummaries, Recording::On));
        let sent = source.settings_sent();
        let local = FixedLocal::default();
        let starts = local.starts();
        let mut h = harness(app_with(
            Box::new(InlineFeed::new(source)),
            look,
            None,
            Some(Endpoint::service()),
            Box::new(local),
        ));
        h.run();
        open(&mut h, "Settings");
        click_in_view(&mut h, STOP);
        assert!(value_of(&h, CONFIRM_NAME).starts_with("Stop recording?"));
        click_in_view(&mut h, CANCEL);
        assert_eq!(
            changes(&sent),
            Vec::<Request>::new(),
            "nothing sent on Cancel"
        );
        assert!(!has_value(&h, BANNER_NAME));

        click_in_view(&mut h, STOP);
        click_in_view(&mut h, CONFIRM_STOP);
        assert_eq!(changes(&sent), [Request::SetRecording { on: false }]);
        let since = last_tick(&trace());
        assert_eq!(
            value_of(&h, RECORDING_NAME),
            format!("Stopped since {}", profile(look).date_time(since))
        );
        for page in Page::ALL {
            h.state_mut().page = page;
            h.run();
            let banner = value_of(&h, BANNER_NAME);
            assert!(
                banner.starts_with(&format!(
                    "Recording has been stopped since {}",
                    profile(look).date_time(since)
                )),
                "{}: {banner}",
                page.title()
            );
            assert!(h.state().faults_on(page).is_empty(), "{}", page.title());
        }
        h.state_mut().page = Page::Now;
        h.run();
        h.get_by_label(OPEN_SETTINGS).click();
        h.run();
        assert_eq!(h.state().page, Page::Settings);

        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        click_in_view(&mut h, START);
        assert_eq!(
            changes(&sent).last(),
            Some(&Request::SetRecording { on: true })
        );
        assert!(!has_value(&h, BANNER_NAME), "the banner goes with the stop");
        assert_eq!(
            starts.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "RS-5: the window starts the agent"
        );
    }
}

/// S10 detail 3 (2026-11-09): one warning under the list, for the choice in force only: what it takes
/// away from Advice and Compare; the other shorter choices show none until picked.
#[test]
fn only_the_choice_in_force_states_what_it_takes_away_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (h, _) = settings_harness(
            trace_source().with_settings(reply(Choice::OneWeek, Recording::On)),
            look,
        );
        let week = value_of(&h, &warning_name(Choice::OneWeek));
        assert!(week.starts_with("With 1 week: "), "{week}");
        // G-01 (item 409): D15's 30 days of System-log events are kept with the history tier.
        assert!(
            week.contains("5 setup checks and the workload advice lack evidence"),
            "{week}"
        );
        assert!(week.contains("Compare reaches back 1 week"), "{week}");
        for choice in [Choice::OneDay, Choice::OneMonth] {
            assert!(!has_value(&h, &warning_name(choice)), "{choice:?}");
        }
    }
}

/// S10 detail 6 (2026-11-09, DEC-189): after "Turn recording on" the window starts the agent on the
/// installed service even when the agent does not start at sign-in.
#[test]
fn the_agent_starts_after_recording_is_on_even_when_it_does_not_start_at_sign_in() {
    let source = trace_source().with_settings(reply(
        Choice::KeepSummaries,
        Recording::Stopped {
            since: an_hour_ago(),
        },
    ));
    let mut local = FixedLocal::default();
    local.sign_in = false;
    let starts = local.starts();
    let mut h = harness(app_with(
        Box::new(InlineFeed::new(source)),
        DARK,
        None,
        Some(Endpoint::service()),
        Box::new(local),
    ));
    h.run();
    open(&mut h, "Settings");
    click_in_view(&mut h, START);
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Item 565 (BC-3515): a window in another session than the console's starts no agent after recording is on (the
/// collector would not count it).
#[test]
fn a_window_in_another_session_starts_no_agent_after_recording_is_on() {
    let source = trace_source().with_settings(reply(
        Choice::KeepSummaries,
        Recording::Stopped {
            since: an_hour_ago(),
        },
    ));
    let mut local = FixedLocal::default();
    local.session = perfy::ui::agent_session::AgentSession::Other;
    let starts = local.starts();
    let mut h = harness(app_with(
        Box::new(InlineFeed::new(source)),
        DARK,
        None,
        Some(Endpoint::service()),
        Box::new(local),
    ));
    h.run();
    open(&mut h, "Settings");
    click_in_view(&mut h, START);
    assert!(!has_value(&h, BANNER_NAME), "recording is on");
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// RS-5: a console host's window starts no agent (it would be the installed service's).
#[test]
fn a_console_hosts_window_starts_no_agent_after_recording_is_on() {
    let source = trace_source().with_settings(reply(
        Choice::KeepSummaries,
        Recording::Stopped {
            since: an_hour_ago(),
        },
    ));
    let local = FixedLocal::default();
    let starts = local.starts();
    let mut h = harness(app_with(
        Box::new(InlineFeed::new(source)),
        DARK,
        None,
        None,
        Box::new(local),
    ));
    h.run();
    assert!(
        has_value(&h, BANNER_NAME),
        "a stop made before the window opened"
    );
    open(&mut h, "Settings");
    click_in_view(&mut h, START);
    assert!(!has_value(&h, BANNER_NAME));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn an_older_service_is_offered_nothing_to_click_and_sent_nothing() {
    for look in [DARK, LIGHT] {
        let (mut h, sent) = settings_harness(
            trace_source()
                .with_settings(reply(Choice::KeepSummaries, Recording::On))
                .with_protocol(6),
            look,
        );
        let line = state_line(&h);
        assert!(
            line.starts_with("The Perfy service is older than this window (service protocol 6"),
            "{line}"
        );
        no_choice_and_no_button(&h);
        assert!(
            sent.lock().expect("log").is_empty(),
            "no request reaches it"
        );
        assert!(!has_value(&h, BANNER_NAME));
        assert!(retention(&mut h).starts_with("Raw samples 30 days"));
    }
}

/// #191: a service that cannot answer now (it is starting, the only `Unavailable` since S6) is not said to lack
/// support for the settings; its own reason is shown.
#[test]
fn a_service_that_cannot_give_its_settings_now_says_why_without_claiming_no_support() {
    for look in [DARK, LIGHT] {
        let (h, sent) = settings_harness(
            trace_source()
                .with_settings(reply(Choice::KeepSummaries, Recording::On))
                .with_settings_refusal(
                    ErrorCode::Unavailable,
                    "the service is starting; its settings are not ready yet",
                ),
            look,
        );
        let line = state_line(&h);
        assert_eq!(
            line,
            "The Perfy service did not give its settings; the window asks again shortly. The service said: the \
             service cannot answer now: the service is starting; its settings are not ready yet."
        );
        no_choice_and_no_button(&h);
        assert!(changes(&sent).is_empty());
        assert!(!has_value(&h, BANNER_NAME));
    }
}

/// The settings answer with its first differing byte from another choice's (the choice code) set to 9. The
/// signature is the tamper hook's, which may also shorten an answer.
#[allow(clippy::ptr_arg)]
fn unknown_choice(payload: &mut Vec<u8>) {
    let encoded = |c: Choice| {
        ServerMessage::Reply {
            req_id: 1,
            reply: Reply::Settings(Box::new(reply(c, Recording::On))),
        }
        .to_payload()
        .expect("encodes")
    };
    let (a, b) = (encoded(Choice::OneDay), encoded(Choice::OneWeek));
    let at = a
        .iter()
        .zip(&b)
        .position(|(x, y)| x != y)
        .expect("the choice byte");
    payload[at] = 9;
}

#[test]
fn an_answer_with_an_unknown_choice_code_could_not_be_read() {
    for look in [DARK, LIGHT] {
        let (h, _) = settings_harness(
            trace_source()
                .with_settings(reply(Choice::KeepSummaries, Recording::On))
                .with_settings_tamper(unknown_choice),
            look,
        );
        let line = state_line(&h);
        assert!(
            line.starts_with("The service's settings could not be read"),
            "{line}"
        );
        no_choice_and_no_button(&h);
        assert!(h.state().page_fault(Page::Settings).is_none());
    }
}

#[test]
fn absurd_answers_are_drawn() {
    let huge = MeasuredProfile {
        raw_bytes_per_day: Some(u64::MAX),
        minute_bytes_per_day: Some(u64::MAX),
        hour_bytes_per_day: Some(u64::MAX),
        rest_bytes_per_day: Some(u64::MAX),
        overhead_permille: Some(u32::MAX),
        recording_permille: Some(1000),
        observed_days: u32::MAX,
    };
    let unmeasured = MeasuredProfile {
        observed_days: 0,
        ..measured()
    };
    let long_ago = Timestamp::from_secs(1_000_000_000);
    let overdue = PendingChange {
        kept: Choice::KeepSummaries,
        not_before: long_ago,
        at: long_ago,
        raw_before: None,
        minute_before: None,
        history_before: Some(long_ago),
    };
    for look in [DARK, LIGHT] {
        let (h, _) = settings_harness(
            trace_source().with_settings(SettingsReply {
                profile: huge,
                ..reply(Choice::KeepSummaries, Recording::On)
            }),
            look,
        );
        assert!(value_of(&h, &size_name(Choice::KeepSummaries)).contains("TB"));

        let (h, _) = settings_harness(
            trace_source().with_settings(SettingsReply {
                profile: unmeasured,
                ..reply(Choice::KeepSummaries, Recording::On)
            }),
            look,
        );
        assert_eq!(
            value_of(&h, &size_name(Choice::OneDay)),
            "size not known yet (all data 1 day)"
        );
        assert!(value_of(&h, BASIS_NAME).starts_with("The sizes show once"));

        let (h, _) = settings_harness(
            trace_source().with_settings(SettingsReply {
                pending: Some(overdue),
                // Control characters, within the wire's 256 bytes.
                error: Some("tab\there\u{1b}[31m ".repeat(16)),
                recording: Recording::Stopped {
                    since: Timestamp::from_micros(i64::MIN),
                },
                ..reply(Choice::OneYear, Recording::On)
            }),
            look,
        );
        let pending = value_of(&h, PENDING_NAME);
        assert!(
            pending.contains("runs at the next nightly maintenance"),
            "{pending}"
        );
        assert!(
            h.query_by_label(&undo_button(Choice::KeepSummaries))
                .is_some()
        );
        let problem = value_of(&h, FILE_PROBLEM_NAME);
        assert!(!problem.contains('\u{1b}'), "{problem}");
        assert!(
            has_value(&h, BANNER_NAME),
            "a stop at an absurd time still shows"
        );
        assert!(h.state().page_fault(Page::Settings).is_none());
    }
}

/// #88: Measurements names the gap of a stop in its gap line: the page's, in the status line (item 296), since the
/// stop is the collector's own gap, which the store reports in every series and so in its witnesses.
#[test]
fn measurements_names_the_gap_of_a_stop_in_both_themes() {
    let trace = trace();
    let first = trace.frames.first().expect("frames").tick;
    let gap = Gap {
        from: first.checked_add_micros(10_000_000).expect("in range"),
        to: first.checked_add_micros(12_000_000).expect("in range"),
        reason: GapReason::RecordingStopped,
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(with_collector_gap(trace_source(), &trace, gap), look);
        open(&mut h, "Measurements");
        h.run();
        let gaps = value_of(&h, perfy::ui::pages::history::GAPS_NAME);
        assert!(gaps.ends_with("1 recording stopped (2\u{a0}s)"), "{gaps}");
    }
}

/// Item 219: over a service that tells the age of the stored history, a shorter choice that deletes nothing (three
/// days of history, 1 week) is sent at once, with no question and no shortening notice; one that deletes asks as before.
#[test]
fn a_shortening_that_deletes_nothing_is_sent_without_a_question() {
    let now = perfy_model::time::Timestamp::from_secs(1_794_100_000);
    let young = perfy_wire::settings::HistorySpan {
        now,
        raw: Some(perfy_model::time::Timestamp::from_secs(
            1_794_100_000 - 3 * 86_400,
        )),
        minute: Some(perfy_model::time::Timestamp::from_secs(
            1_794_100_000 - 3 * 86_400,
        )),
        history: Some(perfy_model::time::Timestamp::from_secs(
            1_794_100_000 - 3 * 86_400,
        )),
    };
    let (mut h, sent) = settings_harness(
        trace_source()
            .with_settings(reply(Choice::KeepSummaries, Recording::On))
            .with_history_span(young),
        DARK,
    );
    for _ in 0..3 {
        h.run();
    }
    click_in_view(&mut h, "1 week");
    assert!(!has_value(&h, CONFIRM_NAME));
    assert_eq!(
        changes(&sent),
        [Request::SetRetention {
            choice: Choice::OneWeek
        }]
    );
    assert!(!has_value(&h, PENDING_NAME));
    let (mut h, sent) = settings_harness(
        trace_source()
            .with_settings(reply(Choice::KeepSummaries, Recording::On))
            .with_history_span(young),
        DARK,
    );
    for _ in 0..3 {
        h.run();
    }
    click_in_view(&mut h, "1 day");
    assert!(has_value(&h, CONFIRM_NAME));
    assert!(changes(&sent).is_empty());
}
