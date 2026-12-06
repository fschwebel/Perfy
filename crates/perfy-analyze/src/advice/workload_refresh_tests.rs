//! Item 408: the GAME items on the refresh rate Windows ran the display at (RD-08, BC-3146), on the power source of a
//! laptop's gaming seconds (G-08, BC-3157) and on each game's own figures (BC-3155). Every evaluation also runs the
//! wording check.

// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn at(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

fn cpu1t() -> ResourceRef {
    ResourceRef::new(ResourceKind::Cpu1T, "")
}

/// A day of `w` with `seconds`, all of them LIMITED.
fn agg(w: Workload, n: i64, seconds: u64) -> DayAggregate {
    DayAggregate {
        workload: w,
        day: Date::of(at(n)),
        seconds,
        confidence_sum: 0.8 * seconds as f64,
        confidence_n: seconds,
        states: vec![(State::Limited, seconds)],
        dominant: Vec::new(),
        on: Vec::new(),
        tags: Vec::new(),
        overlaps: None,
    }
}

fn session(n: i64, seconds: u32) -> SessionSummary {
    SessionSummary {
        workload: Workload::Game,
        start: at(n),
        end: Timestamp::from_secs(NOW - n * DAY + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![(gpu(), 0.9)],
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: Some("game.exe".to_owned()),
        fps_capped: None,
    }
}

fn inventory(items: &[(&str, &str)]) -> Snapshot {
    Snapshot::new(
        at(0),
        items
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).unwrap())
            .collect(),
    )
    .unwrap()
}

/// The advice of `t`, whose every text a user reads follows the writing rules (advisor.md §12.7, `words::problems`).
fn run(t: &WorkloadTelemetry, inv: &Snapshot) -> WorkloadAdvice {
    let a = evaluate(&WorkloadInputs {
        now: at(0),
        telemetry: t,
        day0: None,
        inventory: Some(inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    a
}

fn find(a: &WorkloadAdvice, rule: RuleKey) -> Option<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
}

/// Every step of every item.
fn actions(a: &WorkloadAdvice) -> Vec<String> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .flat_map(|i| i.actions.iter().cloned())
        .collect()
}

/// A monitor whose EDID prefers 60 Hz and advertises up to 144 Hz, without VRR.
fn edid_prefers_60() -> Snapshot {
    inventory(&[
        ("display.0.mode", "2560x1440 60.00 Hz"),
        ("display.0.refresh_rates", "60.00, 144.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ])
}

/// A monitor of `hz` only, with the VRR range `vrr` (inventory value), and `extra` facts.
fn monitor_of(hz: &str, vrr: &str, extra: &[(&str, &str)]) -> Snapshot {
    let mode = format!("2560x1440 {hz} Hz");
    let rates = format!("{hz} Hz");
    let mut items = vec![
        ("display.0.mode", mode.as_str()),
        ("display.0.refresh_rates", rates.as_str()),
        ("display.0.vrr", vrr),
    ];
    items.extend_from_slice(extra);
    inventory(&items)
}

/// Three GAME days of 3600 s, one session each, Windows running the display at `hz` in each session (`None`: not
/// read).
fn games(hz: Option<f64>) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        days.push(agg(Workload::Game, d, 3600));
        sessions.push(session(d, 3600));
    }
    let mut t = WorkloadTelemetry {
        days,
        sessions,
        versions: vec![18],
        ..WorkloadTelemetry::empty(at(7), at(0))
    };
    t.game_seconds.sessions = t
        .sessions
        .iter()
        .map(|s| SessionReadings {
            start: s.start,
            refresh_hz: hz,
            power: None,
            display: None,
        })
        .collect();
    t
}

/// `t` with every session's game shown on `display` (items 466, 483; `None`: not read).
fn shown_on(mut t: WorkloadTelemetry, display: Option<ShownOn>) -> WorkloadTelemetry {
    for r in &mut t.game_seconds.sessions {
        r.display = display.clone();
    }
    t
}

/// The monitor of the primary display of [`two_displays`] (`display.0.monitor`).
const PRIMARY: &str = "AAA 0001";
/// The monitor of its second display (`display.1.monitor`).
const SECOND: &str = "BBB 0002";

/// Item 483: the session's game shown on the monitor `monitor` (its identity at the session's time).
fn on_monitor(monitor: &str) -> Option<ShownOn> {
    Some(ShownOn::Monitor(monitor.to_owned()))
}

/// Item 466: two displays, the primary (`display.0`, monitor [`PRIMARY`]) a monitor that advertises the rates
/// `primary` and `display.1` (monitor [`SECOND`]) one that advertises `second` (inventory values, "60.00, 144.00 Hz"),
/// both preferring 60 Hz, without VRR.
fn two_displays(primary: &str, second: &str) -> Snapshot {
    inventory(&[
        ("display.count", "2"),
        ("display.0.monitor", PRIMARY),
        ("display.0.mode", "2560x1440 60.00 Hz"),
        ("display.0.refresh_rates", primary),
        ("display.0.vrr", "not advertised"),
        ("display.1.monitor", SECOND),
        ("display.1.mode", "1920x1080 60.00 Hz"),
        ("display.1.refresh_rates", second),
        ("display.1.vrr", "not advertised"),
    ])
}

/// Whether `item`'s evidence cites the inventory key `key`.
fn cites(item: &TelemetryItem, key: &str) -> bool {
    item.evidence
        .iter()
        .any(|e| matches!(&e.source, crate::advice::Source::Inventory(k) if k == key))
}

/// `t` with 2000 of each day's 3600 s CAPPED, the capped seconds at a median `fps` (D-15), the busier of the GPU and
/// the processor idle 45 % of each frame.
fn capped(mut t: WorkloadTelemetry, fps: f64) -> WorkloadTelemetry {
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(fps);
        s.fps_capped = Some(CappedFps {
            seconds: 2000,
            p50: Some(fps),
        });
    }
    t.headroom.push((Workload::Game, 0.45));
    t
}

/// `t` with the main thread limiting 1200 of each day's and each session's seconds, at a median `fps`.
fn main_thread(mut t: WorkloadTelemetry, fps: f64) -> WorkloadTelemetry {
    for d in &mut t.days {
        d.dominant.push((cpu1t(), 1200));
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(fps);
        s.limiters.push((cpu1t(), 1200));
    }
    t
}

// --- RD-08: the rate Windows ran the display at -----------------------------------------------------------------

/// GAME.display states the rate Windows ran the display at and the monitor's highest rate, and its refresh step is a
/// setting, not a check, when Windows ran it below. Before (preferred mode only) the step could only be a check, and
/// came back once followed.
#[test]
fn the_display_item_states_the_running_rate_and_sets_the_highest() {
    let a = run(&capped(games(Some(60.0)), 60.0), &edid_prefers_60());
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.summary
            .contains("Windows ran the display at 60 Hz, and the monitor advertises up to 144 Hz."),
        "{}",
        d.summary
    );
    assert_eq!(
        d.actions,
        [
            "Set the refresh rate to 144 Hz in Settings, System, Display, Advanced display, where Windows offers that \
             rate at your resolution: Windows ran the display at 60 Hz, and the monitor advertises up to 144 Hz."
        ]
    );
    assert!(
        d.evidence
            .iter()
            .any(|e| e.value == "Windows ran the display at 60 Hz in 3 gaming sessions"),
        "{:?}",
        d.evidence
    );
}

/// Follow-the-advice (RD-08, BC-3146): before, Windows ran the display at 60 Hz and a game ran at 100 fps: GAME.cpu1t
/// raises the refresh to the monitor's 144 Hz instead of capping at 60 Hz. After the step, the next evaluation at
/// 144 Hz (the EDID still prefers 60 Hz) gives no step that caps at 60 Hz or sets the refresh again.
#[test]
fn after_the_refresh_step_no_step_caps_at_the_old_rate() {
    let inv = edid_prefers_60();
    let before = run(&main_thread(games(Some(60.0)), 100.0), &inv);
    let c = find(&before, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert!(
        c.actions.iter().any(|x| x
            == "Set the refresh rate to 144 Hz in Settings, System, Display, Advanced display, where Windows offers \
                that rate at your resolution: game.exe ran at a median 100 frames per second, above the 60 Hz Windows \
                ran the display at, and the monitor advertises up to 144 Hz."),
        "{:?}",
        c.actions
    );
    assert!(
        actions(&before)
            .iter()
            .all(|x| !x.contains("Cap the frame rate")),
        "{:?}",
        actions(&before)
    );
    // The step followed: Windows runs the display at 144 Hz; the game at 100 fps, and capped at 144 fps by vsync in
    // some of its time.
    let mut t = capped(games(Some(144.0)), 144.0);
    t = main_thread(t, 100.0);
    for s in &mut t.sessions {
        s.fps_capped = Some(CappedFps {
            seconds: 2000,
            p50: Some(144.0),
        });
    }
    let after = run(&t, &inv);
    for x in actions(&after) {
        assert!(
            !x.contains("60 Hz")
                && !x.contains("refresh rate to")
                && !x.contains("Cap the frame rate"),
            "{x}"
        );
    }
    let d = find(&after, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(d.phase, Phase::Ok, "{d:?}");
    assert!(
        d.summary.contains(
            "Windows ran the display at 144 Hz, the highest rate the monitor advertises."
        ),
        "{}",
        d.summary
    );
}

/// ADVICE-ACTION's frame cap comes back on the running rate: a game at 100 fps on a display Windows runs at 60 Hz, its
/// highest, is told to cap at 60 Hz (a few frames below it with VRR); with the preferred mode only, no cap step
/// (REL-F02).
#[test]
fn a_game_faster_than_the_running_rate_gets_a_frame_cap_at_it() {
    let t = main_thread(games(Some(60.0)), 100.0);
    let a = run(&t, &monitor_of("60.00", "not advertised", &[]));
    let c = find(&a, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert!(
        c.actions.iter().any(|x| x
            == "Cap the frame rate at 60 Hz, the rate Windows ran the display at, in the game or in the graphics \
                driver: game.exe ran at a median 100 frames per second, and the frames the display cannot show still \
                load the main thread."),
        "{:?}",
        c.actions
    );
    let a = run(&t, &monitor_of("60.00", "48-60 Hz", &[]));
    let c = find(&a, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert!(
        c.actions
            .iter()
            .any(|x| x.starts_with("Cap the frame rate a few frames per second below 60 Hz")),
        "{:?}",
        c.actions
    );
    // At 60 fps the game does not run faster than the display: no cap.
    let a = run(
        &main_thread(games(Some(60.0)), 60.0),
        &monitor_of("60.00", "not advertised", &[]),
    );
    assert!(
        actions(&a)
            .iter()
            .all(|x| !x.contains("Cap the frame rate"))
    );
    // Without the running rate, the preferred mode gives no cap.
    let a = run(
        &main_thread(games(None), 100.0),
        &monitor_of("60.00", "not advertised", &[]),
    );
    assert!(
        actions(&a)
            .iter()
            .all(|x| !x.contains("Cap the frame rate"))
    );
}

/// RD-08 (BC-3146): with the preferred mode only (no reading of the running rate), no text gives that mode's rate as
/// the rate Windows runs; the refresh step stays a check.
#[test]
fn with_the_preferred_mode_only_no_text_gives_it_as_the_running_rate() {
    let a = run(&capped(games(None), 60.0), &edid_prefers_60());
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.summary.contains(
            "The monitor's preferred mode is 60 Hz and it advertises up to 144 Hz; Perfy did not read the rate \
             Windows ran it at."
        ),
        "{}",
        d.summary
    );
    assert!(
        d.actions.first().is_some_and(
            |x| x.starts_with("If Windows runs the display below 144 Hz, set it to 144 Hz")
        ),
        "{:?}",
        d.actions
    );
    for x in d.user_texts() {
        assert!(
            !x.contains("Windows ran the display")
                && !x.contains("60 Hz display")
                && !x.contains("runs at 60 Hz"),
            "{x}"
        );
    }
}

/// RD-08: the frame rates come from the sessions Windows ran at the latest rate: two older sessions held at 60 fps at
/// 60 Hz and the latest at 144 fps at 144 Hz are at the refresh, not "held at 60 fps below 144 Hz".
#[test]
fn sessions_at_another_rate_are_left_out_of_the_frame_rates() {
    let mut t = capped(games(Some(60.0)), 60.0);
    if let Some(latest) = t.sessions.iter_mut().find(|s| s.start == at(0)) {
        latest.fps_p50 = Some(144.0);
        latest.fps_capped = Some(CappedFps {
            seconds: 2000,
            p50: Some(144.0),
        });
    }
    for r in &mut t.game_seconds.sessions {
        if r.start == at(0) {
            r.refresh_hz = Some(143.98);
        }
    }
    let a = run(&t, &edid_prefers_60());
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(d.phase, Phase::Ok, "{d:?}");
    assert!(d.actions.is_empty(), "{:?}", d.actions);
    assert!(
        d.evidence.iter().any(|e| e.value
            == "2 gaming sessions left out of the frame rates: run at another refresh rate or mostly on battery"),
        "{:?}",
        d.evidence
    );
}

/// GAME.vsync's half-rate cap names the rate Windows ran the display at.
#[test]
fn the_vsync_half_rate_cap_is_a_number_on_the_running_rate() {
    let mut t = games(Some(144.0));
    for d in &mut t.days {
        d.tags.push((Tag::VsyncQuantised, 900));
        d.dominant.push((cpu1t(), 900));
    }
    let a = run(&t, &monitor_of("144.00", "not advertised", &[]));
    let v = find(&a, RuleKey::GameVsync).expect("GAME.vsync");
    assert!(
        v.actions.iter().any(|x| x.contains(
            "You can also cap the frame rate at 72 frames per second, half the 144 Hz Windows ran the display at, \
             which vsync then holds steadily."
        )),
        "{:?}",
        v.actions
    );
}

// --- Item 466: the display that showed the game -----------------------------------------------------------------

/// The refresh step GAME.display gives on a display that advertises up to 144 Hz, run at 60 Hz.
const SET_144: &str = "Set the refresh rate to 144 Hz in Settings, System, Display, Advanced display, where Windows \
                       offers that rate at your resolution: Windows ran the display at 60 Hz, and the monitor \
                       advertises up to 144 Hz.";

/// Item 466: a primary display of up to 144 Hz and the game on a second display of 60 Hz, which Windows ran at 60 Hz,
/// its highest rate: no step sets the refresh rate to 144 Hz, GAME.display says that display ran at its highest rate
/// and cites its facts, and GAME.cpu1t caps a game at 100 fps at 60 Hz. Before, every GAME item read `display.0` and
/// said "Set the refresh rate to 144 Hz ... the monitor advertises up to 144 Hz".
#[test]
fn the_refresh_step_reads_the_display_that_showed_the_game() {
    let inv = two_displays("60.00, 144.00 Hz", "60.00 Hz");
    let a = run(
        &shown_on(capped(games(Some(60.0)), 60.0), on_monitor(SECOND)),
        &inv,
    );
    for x in actions(&a) {
        assert!(!x.contains("144 Hz"), "{x}");
    }
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.summary
            .contains("Windows ran the display at 60 Hz, the highest rate the monitor advertises."),
        "{}",
        d.summary
    );
    assert!(
        cites(d, "display.1.refresh_rates") && cites(d, "display.1.mode"),
        "{:?}",
        d.evidence
    );
    assert!(!cites(d, "display.0.refresh_rates"), "{:?}", d.evidence);
    let a = run(
        &shown_on(main_thread(games(Some(60.0)), 100.0), on_monitor(SECOND)),
        &inv,
    );
    let c = find(&a, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert!(
        c.actions
            .iter()
            .any(|x| x
                .starts_with("Cap the frame rate at 60 Hz, the rate Windows ran the display at")),
        "{:?}",
        c.actions
    );
    for x in actions(&a) {
        assert!(!x.contains("144 Hz"), "{x}");
    }
}

/// Item 466: the reverse case: a primary display of 60 Hz and the game on a second display that advertises up to
/// 144 Hz, which Windows ran at 60 Hz: GAME.display sets that display's refresh rate to 144 Hz. Before, the primary's
/// 60 Hz gave no step.
#[test]
fn a_game_on_a_faster_second_display_gets_its_refresh_step() {
    let inv = two_displays("60.00 Hz", "60.00, 144.00 Hz");
    let a = run(
        &shown_on(capped(games(Some(60.0)), 60.0), on_monitor(SECOND)),
        &inv,
    );
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(d.actions, [SET_144]);
    assert!(
        d.summary
            .contains("Windows ran the display at 60 Hz, and the monitor advertises up to 144 Hz."),
        "{}",
        d.summary
    );
    assert!(cites(d, "display.1.refresh_rates"), "{:?}", d.evidence);
}

/// Item 483 (R466-F1): the sessions ran on the monitor [`SECOND`], `display.1` at their time; since then the displays
/// changed (a dock, another primary display) and that monitor is `display.0`, while `display.1` is now the other
/// monitor, of 60 Hz only. The GAME items read the session's monitor where it is now: GAME.display sets its refresh
/// rate to 144 Hz and cites `display.0`. Before, the session's index 1 was read in today's list: the other monitor's
/// facts, and no step.
#[test]
fn after_a_change_of_the_displays_the_sessions_monitor_is_read_where_it_is_now() {
    let now = inventory(&[
        ("display.count", "2"),
        ("display.0.monitor", SECOND),
        ("display.0.mode", "1920x1080 60.00 Hz"),
        ("display.0.refresh_rates", "60.00, 144.00 Hz"),
        ("display.0.vrr", "not advertised"),
        ("display.1.monitor", PRIMARY),
        ("display.1.mode", "2560x1440 60.00 Hz"),
        ("display.1.refresh_rates", "60.00 Hz"),
        ("display.1.vrr", "not advertised"),
    ]);
    let a = run(
        &shown_on(capped(games(Some(60.0)), 60.0), on_monitor(SECOND)),
        &now,
    );
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(d.actions, [SET_144]);
    assert!(
        cites(d, "display.0.refresh_rates") && !cites(d, "display.1.refresh_rates"),
        "{:?}",
        d.evidence
    );
}

/// Item 483 (R466-F1): a session's monitor that the inventory no longer lists (disconnected since), a display that was
/// not identified at the session's time, and an inventory without `display.count` give no EDID-based step or figure:
/// no refresh step from another display's advertised rates, no display fact cited, and the summary states only the rate
/// Windows ran the display at. The steps on that rate stay (GAME.cpu1t's cap at 60 Hz). Before, the primary display's
/// facts were read for such a session (`display.0`, the fallback of an index the list does not reach).
#[test]
fn a_monitor_no_longer_listed_gives_no_edid_step() {
    let inv = two_displays("60.00, 144.00 Hz", "60.00 Hz");
    let no_count = inventory(&[
        ("display.0.monitor", PRIMARY),
        ("display.0.mode", "2560x1440 60.00 Hz"),
        ("display.0.refresh_rates", "60.00, 144.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ]);
    for (shown, inv) in [
        (on_monitor("CCC 0003"), &inv),
        (Some(ShownOn::Unidentified), &inv),
        (on_monitor(PRIMARY), &no_count),
    ] {
        let a = run(
            &shown_on(capped(games(Some(60.0)), 60.0), shown.clone()),
            inv,
        );
        for x in actions(&a) {
            assert!(!x.contains("144 Hz"), "{shown:?}: {x}");
        }
        let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
        assert!(
            d.summary.contains("Windows ran the display at 60 Hz.")
                && !d.summary.contains("advertises"),
            "{shown:?}: {}",
            d.summary
        );
        assert!(
            !d.evidence
                .iter()
                .any(|e| matches!(&e.source, crate::advice::Source::Inventory(k) if k.starts_with("display."))),
            "{shown:?}: {:?}",
            d.evidence
        );
        let a = run(
            &shown_on(main_thread(games(Some(60.0)), 100.0), shown.clone()),
            inv,
        );
        let c = find(&a, RuleKey::GameCpu1t).expect("GAME.cpu1t");
        assert!(
            c.actions.iter().any(|x| x
                .starts_with("Cap the frame rate at 60 Hz, the rate Windows ran the display at")),
            "{shown:?}: {:?}",
            c.actions
        );
    }
}

/// Item 466: without a reading of the display (sessions stored before the item, no agent), the GAME items read
/// `display.0`, the primary display, as before.
#[test]
fn without_a_reading_of_the_display_the_primary_display_is_read() {
    let inv = two_displays("60.00, 144.00 Hz", "60.00 Hz");
    let a = run(&shown_on(capped(games(Some(60.0)), 60.0), None), &inv);
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(d.actions, [SET_144]);
    assert!(cites(d, "display.0.refresh_rates"), "{:?}", d.evidence);
}

/// Item 466: the display is that of the session the running rate comes from, the latest one: older sessions on the
/// 60 Hz second display do not hide the step of the latest one, on the primary display of up to 144 Hz.
#[test]
fn the_display_is_that_of_the_latest_session() {
    let inv = two_displays("60.00, 144.00 Hz", "60.00 Hz");
    let mut t = shown_on(capped(games(Some(60.0)), 60.0), on_monitor(SECOND));
    for r in &mut t.game_seconds.sessions {
        if r.start == at(0) {
            r.display = on_monitor(PRIMARY);
        }
    }
    let a = run(&t, &inv);
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(d.actions, [SET_144]);
}

// --- BC-3155: each game's own figures ---------------------------------------------------------------------------

/// Two GPU-bound games: a.exe at 135 fps with the GPU limiting 90 % of its time, b.exe at 40 fps with 60 %. One median
/// over every session (135) called both "close to the display's refresh" with little to gain; b.exe can gain up to 2.5
/// times, the bound of the game with the most to gain.
#[test]
fn the_gpu_bound_is_the_game_with_the_most_to_gain() {
    let mut t = games(Some(144.0));
    for d in &mut t.days {
        d.dominant.push((gpu(), 2700));
    }
    for (n, s) in t.sessions.iter_mut().enumerate() {
        let (game, fps, gpu_s) = if n < 2 {
            ("a.exe", 135.0, 3240)
        } else {
            ("b.exe", 40.0, 2160)
        };
        s.game = Some(game.to_owned());
        s.fps_p50 = Some(fps);
        s.limiters.push((gpu(), gpu_s));
    }
    let a = run(&t, &monitor_of("144.00", "not advertised", &[]));
    let g = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(g.phase, Phase::Advised, "{g:?}");
    let ceiling = g.ceiling.as_deref().unwrap_or_default();
    assert!(
        ceiling.contains("(2.50 ×), an upper bound for the game with the most to gain, b.exe: the GPU limited 60 % of its time"),
        "{ceiling}"
    );
    assert!(g.purchase.is_some(), "{g:?}");
    // One game at 135 fps is at the refresh: information.
    let mut one = t.clone();
    one.sessions.truncate(2);
    one.game_seconds.sessions.truncate(2);
    let a = run(&one, &monitor_of("144.00", "not advertised", &[]));
    let g = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(g.phase, Phase::Ok, "{g:?}");
}

/// SPIN-CAP (DEC-150) per game: the PC is "close to its own limit" only when each game is; a game with 40 % idle time
/// in each frame is not, whatever the median of every game's capped time.
#[test]
fn the_spin_cap_state_needs_every_game_near_its_limit() {
    let near = |headroom: Vec<GameHeadroom>, two_games: bool| {
        let mut t = capped(games(Some(60.0)), 60.0);
        t.headroom = vec![(Workload::Game, 0.05)];
        t.game_seconds.game_headroom = headroom;
        if two_games {
            t.sessions[2].game = Some("b.exe".to_owned());
        }
        let a = run(&t, &monitor_of("60.00", "not advertised", &[]));
        find(&a, RuleKey::GameDisplay)
            .expect("GAME.display")
            .clone()
    };
    let per = |a: f64, b: f64| {
        vec![
            GameHeadroom {
                game: Some("game.exe".to_owned()),
                median: a,
                seconds: 4000,
            },
            GameHeadroom {
                game: Some("b.exe".to_owned()),
                median: b,
                seconds: 2000,
            },
        ]
    };
    let d = near(per(0.05, 0.40), true);
    assert!(
        !d.summary.contains("close to its own limit"),
        "{}",
        d.summary
    );
    let d = near(per(0.05, 0.06), true);
    assert!(
        d.summary.contains(
            "in each game the busier of the graphics card and the processor was idle at most about 6.0 % of each \
             frame (the median of that game's capped time): the PC is close to its own limit"
        ),
        "{}",
        d.summary
    );
    // Without per-game medians, two games: the state is not claimed from the median of both.
    let d = near(Vec::new(), true);
    assert!(
        !d.summary.contains("close to its own limit"),
        "{}",
        d.summary
    );
    // One game: its median is the window's.
    let d = near(Vec::new(), false);
    assert!(
        d.summary.contains("close to its own limit"),
        "{}",
        d.summary
    );
}

// --- G-08: the power source of a laptop's gaming seconds ----------------------------------------------------------

/// A laptop with a 144 Hz panel.
fn laptop() -> Snapshot {
    monitor_of("144.00", "not advertised", &[("system.lid", "yes")])
}

/// A cap on battery is the battery's (NVIDIA BatteryBoost caps at 30 fps by default on battery on some laptops): no step
/// raises it; the capped time on mains power, when it holds the item's share, keeps the step.
#[test]
fn on_a_laptop_a_cap_on_battery_is_left_alone() {
    let mut t = capped(games(Some(144.0)), 30.0);
    t.game_seconds.capped_power = Some(PowerSplit {
        mains: 0,
        battery: 6000,
    });
    let a = run(&t, &laptop());
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(d.actions.is_empty(), "{:?}", d.actions);
    assert_eq!(d.phase, Phase::Ok);
    assert!(
        d.notes.iter().any(|n| n.starts_with(
            "The frame rate was capped on battery in 100 % of the capped time with a power reading"
        )),
        "{:?}",
        d.notes
    );
    // On mains power: 6000 of the 10 800 gaming seconds were capped there.
    t.game_seconds.capped_power = Some(PowerSplit {
        mains: 6000,
        battery: 0,
    });
    let a = run(&t, &laptop());
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.actions.first().is_some_and(|x| x.starts_with(
            "When the laptop is plugged in, raise the frame cap that held the game at about 30 frames per second"
        )),
        "{:?}",
        d.actions
    );
    // A desktop has no power reading: unchanged.
    t.game_seconds.capped_power = None;
    let a = run(&t, &monitor_of("144.00", "not advertised", &[]));
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.actions.first().is_some_and(|x| x
            .starts_with("Raise the frame cap that held the game at about 30 frames per second")),
        "{:?}",
        d.actions
    );
}

/// The sessions a laptop ran mostly on battery are left out of the frame rates: held at 30 fps on battery and at the
/// 144 Hz refresh on mains power, the game runs at the refresh.
#[test]
fn a_laptops_sessions_on_battery_are_left_out_of_the_frame_rates() {
    let mut t = capped(games(Some(144.0)), 144.0);
    for s in &mut t.sessions {
        if s.start != at(0) {
            s.fps_capped = Some(CappedFps {
                seconds: 2000,
                p50: Some(30.0),
            });
        }
    }
    for r in &mut t.game_seconds.sessions {
        r.power = Some(if r.start == at(0) {
            PowerSplit {
                mains: 3600,
                battery: 0,
            }
        } else {
            PowerSplit {
                mains: 0,
                battery: 3600,
            }
        });
    }
    let a = run(&t, &laptop());
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(d.actions.is_empty(), "{:?}", d.actions);
    assert!(
        d.summary.contains("held at about 144 frames per second"),
        "{}",
        d.summary
    );
}

/// GAME.ecores on a laptop whose E-core seconds were on battery: no power plan step (Power saver makes the battery
/// last there); on mains power the step is for the time plugged in; a desktop keeps its step.
#[test]
fn on_a_laptop_the_power_plan_step_is_for_the_time_plugged_in() {
    let mut t = games(None);
    for d in &mut t.days {
        d.tags.push((Tag::EcoreMisplaced, 900));
        d.dominant.push((cpu1t(), 1200));
        d.overlaps = Some(Overlaps {
            air_link_net: 0,
            ecore_cpu: 600,
        });
    }
    let saver = [("system.lid", "yes"), ("power.plan", "Power saver")];
    t.game_seconds.ecore_power = Some(PowerSplit {
        mains: 0,
        battery: 2700,
    });
    let a = run(&t, &monitor_of("60.00", "not advertised", &saver));
    let e = find(&a, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(
        e.actions.iter().all(|x| !x.contains("power plan")),
        "{:?}",
        e.actions
    );
    assert!(
        e.notes
            .iter()
            .any(|n| n.starts_with("The game's threads ran on the E-cores on battery in 100 %")),
        "{:?}",
        e.notes
    );
    t.game_seconds.ecore_power = Some(PowerSplit {
        mains: 2700,
        battery: 0,
    });
    let a = run(&t, &monitor_of("60.00", "not advertised", &saver));
    let e = find(&a, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(
        e.actions.iter().any(|x| x.starts_with(
            "When you game with the laptop plugged in, select the Balanced power plan"
        )),
        "{:?}",
        e.actions
    );
    let a = run(
        &t,
        &monitor_of("60.00", "not advertised", &[("power.plan", "Power saver")]),
    );
    let e = find(&a, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(
        e.actions
            .iter()
            .any(|x| x == "Select the Balanced power plan in Control Panel, Power Options."),
        "{:?}",
        e.actions
    );
}

/// GAME.gpupower on a laptop: a power limit held mostly on battery is the battery's (no setting of the card, no
/// figure); partly on battery, a note says which share.
#[test]
fn on_a_laptop_the_power_limit_on_battery_is_the_batterys() {
    let mut t = games(Some(144.0));
    for d in &mut t.days {
        d.dominant.push((gpu(), 2700));
        d.tags.push((Tag::Power, 1800));
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(80.0);
        s.limiters.push((gpu(), 2700));
    }
    let lid = laptop();
    t.game_seconds.gpu_limit_power = Some(PowerSplit {
        mains: 1000,
        battery: 4400,
    });
    let a = run(&t, &lid);
    let p = find(&a, RuleKey::GameGpuPower).expect("GAME.gpupower");
    assert!(
        p.ceiling
            .as_deref()
            .is_some_and(|c| c.starts_with("Most of those seconds were on battery")),
        "{:?}",
        p.ceiling
    );
    assert!(
        p.notes
            .iter()
            .all(|n| !n.contains("tuning software") && !n.contains("AMD Software")),
        "{:?}",
        p.notes
    );
    t.game_seconds.gpu_limit_power = Some(PowerSplit {
        mains: 4400,
        battery: 1000,
    });
    let a = run(&t, &lid);
    let p = find(&a, RuleKey::GameGpuPower).expect("GAME.gpupower");
    assert!(
        p.notes
            .iter()
            .any(|n| n.starts_with("19 % of those seconds were on battery")),
        "{:?}",
        p.notes
    );
}

// --- AGENTS.md §15: absent, absurd and huge readings ----------------------------------------------------------------

/// Absurd running rates are no rate (the preferred mode is read), absurd headrooms are clamped or left out, huge power
/// counts do not overflow: the items still evaluate and pass the wording check.
#[test]
fn absurd_readings_fall_back_and_never_panic() {
    for hz in [0.0, -60.0, f64::NAN, f64::INFINITY, 1e12] {
        let a = run(&capped(games(Some(hz)), 60.0), &edid_prefers_60());
        let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
        assert!(
            d.summary
                .contains("Perfy did not read the rate Windows ran it at"),
            "{hz}: {}",
            d.summary
        );
    }
    let mut t = capped(games(Some(144.0)), 60.0);
    t.game_seconds.game_headroom = vec![
        GameHeadroom {
            game: None,
            median: f64::NAN,
            seconds: u64::MAX,
        },
        GameHeadroom {
            game: Some("x".to_owned()),
            median: 7.0,
            seconds: 0,
        },
    ];
    let huge = Some(PowerSplit {
        mains: u64::MAX,
        battery: u64::MAX,
    });
    t.game_seconds.capped_power = huge;
    t.game_seconds.ecore_power = huge;
    t.game_seconds.gpu_limit_power = huge;
    for inv in [laptop(), monitor_of("144.00", "48-144 Hz", &[])] {
        let a = run(&t, &inv);
        assert!(find(&a, RuleKey::GameDisplay).is_some());
    }
}

/// RD-08: a game at the refresh of a VRR display that Windows ran at 120 Hz, while the monitor advertises 144 Hz, gets
/// the refresh step, not "nothing to change"; at the highest rate it is the recommended setup.
#[test]
fn a_vrr_display_run_below_its_highest_rate_gets_the_refresh_step() {
    let inv = inventory(&[
        ("display.0.mode", "2560x1440 60.00 Hz"),
        ("display.0.refresh_rates", "60.00, 120.00, 144.00 Hz"),
        ("display.0.vrr", "48-144 Hz"),
    ]);
    let a = run(&capped(games(Some(120.0)), 118.0), &inv);
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.actions
            .first()
            .is_some_and(|x| x.starts_with("Set the refresh rate to 144 Hz")),
        "{:?}",
        d.actions
    );
    let a = run(&capped(games(Some(144.0)), 142.0), &inv);
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(d.actions.is_empty(), "{:?}", d.actions);
    assert!(
        d.notes
            .iter()
            .any(|n| n.ends_with("and the display has VRR: nothing to change.")),
        "{:?}",
        d.notes
    );
}

/// RD-08 (BC-3146): without a reading of the running rate, GAME.gpu bounds a faster card's gain by the monitor's highest
/// advertised rate, which bounds any rate Windows runs it at: 45 fps on a monitor that prefers 60 Hz and advertises
/// 144 Hz may gain up to 3.2 times (144 / 45). The preferred mode gave 1.33 times, no bound if Windows ran it at 144 Hz.
#[test]
fn without_a_reading_the_gpu_bound_takes_the_monitors_highest_rate() {
    let mut t = games(None);
    for d in &mut t.days {
        d.dominant.push((gpu(), 2700));
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(45.0);
        s.limiters.push((gpu(), 2700));
    }
    let a = run(&t, &edid_prefers_60());
    let g = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    let ceiling = g.ceiling.as_deref().unwrap_or_default();
    assert!(
        ceiling.contains("(3.20 ×)")
            && ceiling.contains(
                "the display, at its highest 144 Hz, shows at most 144 frames per second"
            ),
        "{ceiling}"
    );
    // With the running rate of 60 Hz, the display shows at most 60 frames per second: 60 / 45.
    let mut t = t.clone();
    for r in &mut t.game_seconds.sessions {
        r.refresh_hz = Some(60.0);
    }
    let a = run(&t, &edid_prefers_60());
    let g = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    let ceiling = g.ceiling.as_deref().unwrap_or_default();
    assert!(
        ceiling.contains("(1.33 ×)")
            && ceiling.contains(
                "the display, at the 60 Hz Windows ran it at, shows at most 60 frames per second"
            ),
        "{ceiling}"
    );
}

/// The frame-cap step of GAME.cpu1t needs a game 5 % above the running rate or more, and raises the refresh rate
/// instead only when the monitor advertises a rate 5 % above it or more.
#[test]
fn the_frame_cap_step_needs_five_percent_over_the_rate_and_the_raise_five_percent_over_it() {
    let cpu1t_actions = |fps: f64, inv: &Snapshot| {
        let a = run(&main_thread(games(Some(60.0)), fps), inv);
        find(&a, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .actions
            .clone()
    };
    let plain = monitor_of("60.00", "not advertised", &[]);
    // 5 % over 60 Hz is 63 frames per second.
    assert!(
        cpu1t_actions(62.0, &plain)
            .iter()
            .all(|x| !x.contains("Cap the frame rate"))
    );
    assert!(
        cpu1t_actions(63.0, &plain)
            .iter()
            .any(|x| x.starts_with("Cap the frame rate at 60 Hz"))
    );
    // A monitor that advertises 62 Hz is not a higher rate worth a setting; one that advertises 63 Hz is.
    let advertising = |rates: &str| {
        inventory(&[
            ("display.0.mode", "2560x1440 60.00 Hz"),
            ("display.0.refresh_rates", rates),
            ("display.0.vrr", "not advertised"),
        ])
    };
    let slightly = cpu1t_actions(100.0, &advertising("60.00, 62.00 Hz"));
    assert!(
        slightly
            .iter()
            .any(|x| x.starts_with("Cap the frame rate at 60 Hz"))
            && slightly.iter().all(|x| !x.contains("refresh rate to")),
        "{slightly:?}"
    );
    let enough = cpu1t_actions(100.0, &advertising("60.00, 63.00 Hz"));
    assert!(
        enough
            .iter()
            .any(|x| x.starts_with("Set the refresh rate to 63 Hz")),
        "{enough:?}"
    );
}

/// The frame-cap step names the game that ran faster than the display, the games, or none.
#[test]
fn the_frame_cap_step_names_the_games_that_ran_faster_than_the_display() {
    let step = |name: &dyn Fn(usize) -> Option<&'static str>| {
        let mut t = main_thread(games(Some(60.0)), 100.0);
        for (i, s) in t.sessions.iter_mut().enumerate() {
            s.game = name(i).map(str::to_owned);
        }
        let a = run(&t, &monitor_of("60.00", "not advertised", &[]));
        find(&a, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .actions
            .iter()
            .find(|x| x.starts_with("Cap the frame rate"))
            .cloned()
            .unwrap_or_default()
    };
    let one = step(&|_| Some("game.exe"));
    assert!(
        one.contains("game.exe ran at a median 100 frames per second, and"),
        "{one}"
    );
    let none = step(&|_| None);
    assert!(
        none.contains("the game ran at a median 100 frames per second, and") || none.is_empty(),
        "{none}"
    );
    let two = step(&|i| Some(if i == 0 { "other.exe" } else { "game.exe" }));
    assert!(
        two.contains("game.exe, other.exe ran at a median 100 frames per second or more"),
        "{two}"
    );
}

/// A game on a GPU whose frame rate is not a positive finite number gets no figure from it; one game's ceiling names
/// no game, the best of several names it.
#[test]
fn the_gpu_ceiling_reads_only_usable_frame_rates_and_names_a_game_among_several() {
    let item_with = |fps: &[(f64, &str)]| {
        let mut t = games(Some(144.0));
        for d in &mut t.days {
            d.dominant.push((gpu(), 2700));
        }
        for (s, (f, name)) in t.sessions.iter_mut().zip(fps.iter().cycle()) {
            s.game = Some((*name).to_owned());
            s.fps_p50 = Some(*f);
            s.limiters.push((gpu(), 2160));
        }
        let a = run(&t, &monitor_of("144.00", "not advertised", &[]));
        find(&a, RuleKey::GameGpu).expect("GAME.gpu").clone()
    };
    let single = item_with(&[(40.0, "a.exe")]);
    let c = single.ceiling.as_deref().unwrap_or_default();
    assert!(
        c.contains("an upper bound: the GPU limited")
            && c.ends_with("the processor may limit sooner."),
        "{c}"
    );
    assert!(!c.contains("with the most to gain"), "{c}");
    for bad in [0.0, -5.0, f64::INFINITY] {
        let i = item_with(&[(bad, "a.exe")]);
        assert_eq!(i.ceiling, None, "{bad}");
    }
}
