//! Behaviour tests of the "Perfy's own cost" card on About (SELF-COST-CARD), through AccessKit, in dark
//! and light themes: the collector's CPU time in ms/s now, its mean and p95 over the window's ring, the shares of
//! one core and of the whole CPU, the DEC-81 budget tone, missing data and absurd values, and the relabel line with
//! its whole-store progress (DEC-170).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::format::NumberStyle;
use perfy::ui::local::{AgentOffer, FixedLocal, LocalFacts, PawnioCheck};
use perfy::ui::model::{Domain, Live, SeriesInfo};
use perfy::ui::source::session::InlineFeed;
use perfy::ui::tone::Tone;
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_win::exposure::Exposure;

const DASH: &str = "\u{2013}";

fn sensors(look: Look) -> Harness<'static, App> {
    let local = FixedLocal::new(LocalFacts {
        agent: AgentOffer::Available,
        runtimes: Vec::new(),
        nvml: perfy::ui::local::NvmlState::Missing,
        pawnio: PawnioCheck::opened(Exposure::NotExposed),
        hw: Default::default(),
        set_aside: Default::default(),
    });
    let mut h = harness(app_with_local(
        Box::new(InlineFeed::new(trace_source())),
        look,
        Box::new(local),
    ));
    h.run();
    open(&mut h, "About");
    // The cost card is below the Hardware support card (DEC-151): the whole page is painted, so its text shapes are.
    tall(&mut h);
    h
}

/// What the cost card's series hold in a test: the CPU rate of each second of the ring in ms/s (the last one is
/// the latest sample; `None`: the series is catalogued and has no sample), the private bytes and the number of
/// logical processors catalogued.
struct Cost {
    ring_ms_per_s: Option<Vec<f64>>,
    private_bytes: Option<f64>,
    logical: u16,
}

impl Cost {
    fn steady(logical: u16) -> Cost {
        Cost {
            ring_ms_per_s: Some(steady_ring()),
            private_bytes: None,
            logical,
        }
    }
}

/// 19 seconds at 10 ms/s and a last second at 13.6 ms/s: the mean is 10.18 and the 95th percentile (nearest rank)
/// the 19th of the 20 sorted values, 10.
fn steady_ring() -> Vec<f64> {
    let mut ring = vec![10.0; 19];
    ring.push(13.6);
    ring
}

/// Sets the collector's cost series in the model of `h`, one tick per second, the CPU time stored in seconds per
/// tick as the collector writes it. `last_raw` replaces the latest sample as it is (absurd values).
fn set_cost(h: &mut Harness<'static, App>, cost: &Cost, last_raw: Option<f64>) {
    let model = &mut h.state_mut().model;
    for metric in ["self.cpu.time", "self.mem.private", "cpu.busy"] {
        let ids: Vec<SeriesId> = model.series_of(metric).map(|s| s.id).collect();
        for id in ids {
            model.series.remove(&id);
            model.live.remove(&id);
        }
    }
    let live = |samples: Vec<(i64, f64)>| Live {
        last: samples
            .last()
            .map(|(t, v)| (Timestamp::from_micros(*t), Some(*v), SampleFlags::NONE)),
        ring: samples.into_iter().collect(),
        period_us: Some(1_000_000),
        ..Default::default()
    };
    let mut add = |id: u32, metric: &str, entity: &str, source: &str| {
        let id = SeriesId(id);
        model.series.insert(
            id,
            SeriesInfo {
                id,
                desc: perfy_model::metrics::desc(
                    metric,
                    EntityKey::parse(entity).expect("key"),
                    source,
                )
                .expect("catalogued"),
                domain: Domain::of_metric(metric),
                metric_label: metric.to_owned(),
                entity_label: entity.to_owned(),
            },
        );
        id
    };
    let cpu = add(9_000_001, "self.cpu.time", "sys", "collector");
    let mem = add(9_000_002, "self.mem.private", "sys", "collector");
    let lps: Vec<SeriesId> = (0..cost.logical)
        .map(|lp| {
            let entity = format!("cpu/pkg0/ccd{}/core{}/lp{lp}", lp / 16, lp / 2);
            add(9_100_000 + u32::from(lp), "cpu.busy", &entity, "pdh-cpu")
        })
        .collect();
    drop(lps);
    if let Some(ring) = &cost.ring_ms_per_s {
        let mut samples: Vec<(i64, f64)> = ring
            .iter()
            .enumerate()
            .map(|(i, ms)| (1_000_000 * (i as i64 + 1), ms / 1000.0))
            .collect();
        if let (Some(raw), Some(s)) = (last_raw, samples.last_mut()) {
            s.1 = raw;
        }
        model.live.insert(cpu, live(samples));
    }
    if let Some(bytes) = cost.private_bytes {
        model.live.insert(mem, live(vec![(1_000_000, bytes)]));
    }
    h.run();
}

fn cost_of(h: &Harness<'static, App>, column: &str) -> String {
    value_of(h, &format!("Perfy cost: Collector: {column}"))
}

/// A text written for the point style, in the style of `look`.
fn styled(look: Look, text: &str) -> String {
    if look.numbers == NumberStyle::Comma {
        text.replace('.', ",")
    } else {
        text.to_owned()
    }
}

/// The card gives the collector's CPU time now (13.6 ms/s), its mean and p95 over the ring, the shares of one core
/// (1.4 %) and of the whole CPU on 32 logical processors (0.04 %), and its private memory, in both themes.
#[test]
fn the_cost_card_gives_the_collectors_rates_and_shares_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = sensors(look);
        let bytes = 52.0 * 1_048_576.0;
        let cost = Cost {
            private_bytes: Some(bytes),
            ..Cost::steady(32)
        };
        set_cost(&mut h, &cost, None);
        let unit = |n: &str| format!("{}\u{a0}ms/s", styled(look, n));
        let pct = |n: &str| format!("{}\u{a0}%", styled(look, n));
        assert_eq!(cost_of(&h, "CPU now"), unit("13.6"));
        assert_eq!(cost_of(&h, "Mean, 15 min"), unit("10.2"));
        assert_eq!(cost_of(&h, "p95, 15 min"), unit("10.0"));
        assert_eq!(cost_of(&h, "Of one logical processor"), pct("1.4"));
        assert_eq!(cost_of(&h, "Of the whole CPU"), pct("0.04"));
        let memory = cost_of(&h, "Private memory");
        assert_eq!(
            memory,
            profile(look).quantity(Unit::Byte, "self.mem.private", bytes)
        );
        assert!(memory.contains("MiB"), "{memory}");
        // Item 623 (R-B-09): the column says which memory measure it shows.
        assert!(h.query_by_label("Private memory").is_some());
        assert_eq!(
            value_of(&h, "Perfy cost: Collector: budget"),
            "budget 15\u{a0}ms/s"
        );
    }
}

/// The whole-CPU share follows the logical processors the window knows: the same 13.6 ms/s on 8 processors is
/// 0.17 % of the whole CPU.
#[test]
fn the_whole_cpu_share_follows_the_logical_processor_count() {
    let mut h = sensors(LIGHT);
    set_cost(&mut h, &Cost::steady(8), None);
    assert_eq!(cost_of(&h, "Of the whole CPU"), "0.17\u{a0}%");
    assert_eq!(cost_of(&h, "Of one logical processor"), "1.4\u{a0}%");
}

/// DEC-81: the budget is in the warning tone when the mean is above 15 ms/s and in no other case: a mean of
/// 14 ms/s with a spike of 20 ms/s now is not over it.
#[test]
fn the_budget_turns_to_the_warning_tone_only_above_15_ms_per_s_in_both_themes() {
    let spike: Vec<f64> = {
        let mut r = vec![14.0; 19];
        r.push(20.0);
        r
    };
    for look in [DARK, LIGHT] {
        for (ring, tone) in [
            (vec![15.1; 20], Tone::Attention),
            (vec![14.9; 20], Tone::Weak),
            (spike.clone(), Tone::Weak),
        ] {
            let mut h = sensors(look);
            let cost = Cost {
                ring_ms_per_s: Some(ring.clone()),
                ..Cost::steady(32)
            };
            set_cost(&mut h, &cost, None);
            assert_eq!(
                text_colour(&h, "Perfy cost: Collector: budget"),
                tone.colour_in(&visuals(&h)),
                "{ring:?}"
            );
        }
    }
}

/// A collector without a value (its series is catalogued, nothing arrived) gives dashes, not zeros; the broker
/// and the agent have no figures and the note says why.
#[test]
fn missing_data_gives_dashes_and_the_broker_and_agent_have_no_figures() {
    for look in [DARK, LIGHT] {
        let mut h = sensors(look);
        let cost = Cost {
            ring_ms_per_s: None,
            private_bytes: None,
            logical: 32,
        };
        set_cost(&mut h, &cost, None);
        for column in [
            "CPU now",
            "Mean, 15 min",
            "p95, 15 min",
            "Of one logical processor",
            "Of the whole CPU",
            "Private memory",
        ] {
            assert_eq!(cost_of(&h, column), DASH, "{column}");
        }
        assert!(!has_value(&h, "Perfy cost: Broker: CPU now"));
        assert!(!has_value(&h, "Perfy cost: Agent: CPU now"));
        tall(&mut h);
        assert!(
            h.query_by_label_contains(
                "The cost of the hardware sensors service and of the agent is not shown"
            )
            .is_some()
        );
    }
}

/// A catalogue without the collector's cost series (a trace, an older service) draws no cost card.
#[test]
fn no_cost_series_means_no_cost_card() {
    let mut h = sensors(DARK);
    {
        let model = &mut h.state_mut().model;
        let ids: Vec<SeriesId> = ["self.cpu.time", "self.mem.private"]
            .iter()
            .flat_map(|m| model.series_of(m).map(|s| s.id).collect::<Vec<_>>())
            .collect();
        for id in ids {
            model.series.remove(&id);
            model.live.remove(&id);
        }
    }
    h.run();
    assert!(!has_value(&h, "Perfy cost: Collector: CPU now"));
}

/// Absurd readings (NaN, infinity, negative, beyond what 1000 processors could use) are dashes, never a panic, and
/// stay out of the statistics.
#[test]
fn absurd_cost_values_render_as_dashes_in_both_themes() {
    for look in [DARK, LIGHT] {
        for raw in [f64::NAN, f64::INFINITY, -5.0, 1e300, f64::MAX] {
            let mut h = sensors(look);
            let cost = Cost {
                ring_ms_per_s: Some(vec![10.0, 10.0, 10.0]),
                private_bytes: Some(f64::NAN),
                logical: 32,
            };
            set_cost(&mut h, &cost, Some(raw));
            for column in [
                "CPU now",
                "Of one logical processor",
                "Of the whole CPU",
                "Private memory",
            ] {
                assert_eq!(cost_of(&h, column), DASH, "{raw}: {column}");
            }
            let mean = cost_of(&h, "Mean, 15 min");
            assert!(mean.starts_with("10"), "{raw}: {mean}");
        }
    }
}

/// Sets the relabel's busy time in the model of `h` (`self.relabel.busy`, seconds per tick as the collector writes
/// it): `ms_per_s` in each second of a 20 s ring.
fn set_relabel(h: &mut Harness<'static, App>, ms_per_s: f64) {
    let model = &mut h.state_mut().model;
    let id = SeriesId(9_000_003);
    model.series.insert(
        id,
        SeriesInfo {
            id,
            desc: perfy_model::metrics::desc("self.relabel.busy", EntityKey::system(), "collector")
                .expect("catalogued"),
            domain: Domain::of_metric("self.relabel.busy"),
            metric_label: "self.relabel.busy".to_owned(),
            entity_label: "sys".to_owned(),
        },
    );
    let samples: Vec<(i64, f64)> = (1..=20)
        .map(|s| (1_000_000 * s, ms_per_s / 1000.0))
        .collect();
    model.live.insert(
        id,
        Live {
            last: samples
                .last()
                .map(|(t, v)| (Timestamp::from_micros(*t), Some(*v), SampleFlags::NONE)),
            ring: samples.into_iter().collect(),
            period_us: Some(1_000_000),
            ..Default::default()
        },
    );
    h.run();
}

/// N3R-F09: while the relabel after a classifier upgrade runs, the card says how much of the CPU time it takes, in
/// both themes; without busy time (it does not run) the line is absent.
#[test]
fn the_cost_card_names_the_relabel_while_it_runs() {
    use perfy::ui::pages::sensors::RELABEL_NAME;
    for look in [DARK, LIGHT] {
        let mut h = sensors(look);
        set_cost(&mut h, &Cost::steady(32), None);
        set_relabel(&mut h, 0.0);
        let idle = has_value(&h, RELABEL_NAME);
        set_relabel(&mut h, 40.0);
        let line = value_of(&h, RELABEL_NAME);
        let expected = format!(
            "Of which up to {}\u{a0}ms/s for updating the stored seconds to the new workload rules after an upgrade",
            styled(look, "40.0")
        );
        assert_eq!((idle, line.starts_with(&expected)), (false, true), "{line}");
    }
}

/// The trace's `Diagnostics` answer with `uptime_s` of service uptime and `cpu_ms` of collector CPU time.
fn diagnostics_at(
    h: &Harness<'static, App>,
    uptime_s: u64,
    cpu_ms: u64,
) -> perfy::ui::source::Event {
    let mut d = h
        .state()
        .model
        .diagnostics
        .clone()
        .expect("the trace answers diagnostics");
    d.uptime_us = uptime_s.saturating_mul(1_000_000);
    d.process_cpu_time_us = cpu_ms.saturating_mul(1_000);
    d.working_set_bytes = 42 << 20;
    perfy::ui::source::Event::Diagnostics(d)
}

/// LE-21: the Perfy health card's collector CPU is its share of the machine over the awake time of this connection,
/// from the `Diagnostics` answers, not since the service started: the service's uptime counts a sleep and the CPU
/// time does not, so after a 12-day sleep it read "below 0.01 %". A step of the uptime longer than a minute between
/// two answers (a sleep) starts the measurement again. In both themes.
#[test]
fn the_collector_cpu_share_counts_the_awake_time_of_the_connection_in_both_themes() {
    const DAY_S: u64 = 86_400;
    for look in [DARK, LIGHT] {
        let mut h = sensors(look);
        // 13 days up, 12 of them asleep: the collector used 10 % of one processor while awake.
        let d = diagnostics_at(&h, 13 * DAY_S, 8_640_000);
        h.state_mut().model.apply(d);
        h.run();
        let collector = value_of(&h, "Health collector");
        assert!(
            collector.starts_with("Collector CPU measured after 30"),
            "{collector}"
        );
        for step in 1..=12u64 {
            let d = diagnostics_at(&h, 13 * DAY_S + step * 5, 8_640_000 + step * 500);
            h.state_mut().model.apply(d);
        }
        h.run();
        let collector = value_of(&h, "Health collector");
        assert!(
            collector.contains(" of the whole CPU over the last 1"),
            "{collector}"
        );
        assert!(!collector.contains("below"), "{collector}");
        // A sleep: the uptime jumps by a day, the CPU time by a second; the measurement starts again.
        let d = diagnostics_at(&h, 14 * DAY_S + 60, 8_646_000 + 1_000);
        h.state_mut().model.apply(d);
        h.run();
        let collector = value_of(&h, "Health collector");
        assert!(
            collector.starts_with("Collector CPU measured after 30"),
            "{collector}"
        );
        // Figures that go back (a service restarted under the same connection) or absurd ones never panic.
        for (up, cpu) in [(10, 5), (u64::MAX, u64::MAX), (0, 0)] {
            let d = diagnostics_at(&h, up, cpu);
            h.state_mut().model.apply(d);
            h.run();
            assert!(value_of(&h, "Health collector").starts_with("Collector CPU "));
        }
    }
}

/// The relabel's progress series as a test sets them (RELABEL-PROGRESS, DEC-170): `None` leaves a series out.
#[derive(Clone, Copy)]
struct Progress {
    done: Option<f64>,
    pending: Option<f64>,
    pause: Option<f64>,
    time_left: Option<f64>,
}

impl Progress {
    /// 62 % done, 40 min left, running.
    fn running() -> Progress {
        Progress {
            done: Some(62_000.0),
            pending: Some(38_000.0),
            pause: Some(0.0),
            time_left: Some(2_400.0),
        }
    }
}

/// Sets the progress series in the model of `h`, each with a 20 s ring ending at the model's clock, so that they
/// are recent.
fn set_progress(h: &mut Harness<'static, App>, progress: Progress) {
    let model = &mut h.state_mut().model;
    let now = model.now().expect("a clock").micros();
    for (i, (metric, value)) in [
        ("self.relabel.done", progress.done),
        ("self.relabel.pending", progress.pending),
        ("self.relabel.pause", progress.pause),
        ("self.relabel.time_left", progress.time_left),
    ]
    .into_iter()
    .enumerate()
    {
        let id = SeriesId(9_000_010 + i as u32);
        model.series.remove(&id);
        model.live.remove(&id);
        let Some(v) = value else {
            continue;
        };
        model.series.insert(
            id,
            SeriesInfo {
                id,
                desc: perfy_model::metrics::desc(metric, EntityKey::system(), "collector")
                    .expect("catalogued"),
                domain: Domain::of_metric(metric),
                metric_label: metric.to_owned(),
                entity_label: "sys".to_owned(),
            },
        );
        let samples: Vec<(i64, f64)> = (0..20).map(|s| (now - 1_000_000 * (19 - s), v)).collect();
        model.live.insert(
            id,
            Live {
                last: samples
                    .last()
                    .map(|(t, v)| (Timestamp::from_micros(*t), Some(*v), SampleFlags::NONE)),
                ring: samples.into_iter().collect(),
                period_us: Some(1_000_000),
                ..Default::default()
            },
        );
    }
    h.run();
}

/// The cost card with the collector's figures, the relabel's busy time `busy` ms/s and its progress `progress`.
fn relabel_card(look: Look, busy: f64, progress: Progress) -> Harness<'static, App> {
    let mut h = sensors(look);
    set_cost(&mut h, &Cost::steady(32), None);
    set_relabel(&mut h, busy);
    set_progress(&mut h, progress);
    h
}

fn relabel_line(h: &Harness<'static, App>) -> Option<String> {
    has_value(h, perfy::ui::pages::sensors::RELABEL_NAME)
        .then(|| value_of(h, perfy::ui::pages::sensors::RELABEL_NAME))
}

/// DEC-170: while the relabel runs, the line gives the share of the stored data done, the running time left at the
/// recent pace (pauses not counted, N125-SR-05) and its busy time, in both themes.
#[test]
fn the_relabel_line_gives_the_share_done_and_the_time_left_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = relabel_card(look, 49.3, Progress::running());
        let line = relabel_line(&h).unwrap_or_default();
        let expected = format!(
            "Updating the stored seconds to the new workload rules: 62\u{a0}% of the stored data done, about \
             40\u{a0}min left at the recent pace, not counting pauses; up to {}\u{a0}ms/s (mean, ",
            styled(look, "49.3")
        );
        assert!(line.starts_with(&expected), "{line}");
    }
}

/// DEC-170: a pause says why in words, a game explicitly, with the estimate kept; blocks that
/// wait for a seal are not "paused" and have no estimate; in both themes.
#[test]
fn the_relabel_line_says_why_it_pauses_in_both_themes() {
    let cases = [
        (1.0, "; paused while a game runs"),
        (2.0, "; paused while a VR app runs"),
        (
            3.0,
            "; paused while memory, commit or the store's disk is saturated",
        ),
        (4.0, "; paused while the PC runs on battery"),
        (5.0, "; paused: the store's disk is full"),
    ];
    for look in [DARK, LIGHT] {
        for (code, pause) in cases {
            let progress = Progress {
                pause: Some(code),
                ..Progress::running()
            };
            let line = relabel_line(&relabel_card(look, 0.0, progress)).unwrap_or_default();
            assert_eq!(
                line,
                format!(
                    "Updating the stored seconds to the new workload rules: 62\u{a0}% of the stored data done, about \
                     40\u{a0}min left at the recent pace, not counting pauses{pause}."
                ),
                "code {code}"
            );
        }
        let waiting = Progress {
            done: Some(99_500.0),
            pending: Some(500.0),
            pause: Some(6.0),
            time_left: Some(120.0),
        };
        assert_eq!(
            relabel_line(&relabel_card(look, 0.0, waiting)).unwrap_or_default(),
            "Updating the stored seconds to the new workload rules: 99\u{a0}% of the stored data done; the rest is \
             updated within 4\u{a0}h, once its block of data is closed."
        );
    }
}

/// DEC-170: without an estimate yet the line says so; once nothing is left the line is gone, even while the busy
/// time of the last minutes is still in the ring.
#[test]
fn the_relabel_line_without_an_estimate_and_once_done() {
    for look in [DARK, LIGHT] {
        let unknown = Progress {
            time_left: None,
            ..Progress::running()
        };
        let line = relabel_line(&relabel_card(look, 0.0, unknown)).unwrap_or_default();
        let done = Progress {
            done: Some(100_000.0),
            pending: Some(0.0),
            pause: Some(0.0),
            time_left: Some(0.0),
        };
        assert_eq!(
            (line, relabel_line(&relabel_card(look, 40.0, done))),
            (
                "Updating the stored seconds to the new workload rules: 62\u{a0}% of the stored data done, time left \
                 not known yet."
                    .to_owned(),
                None
            )
        );
    }
}

/// AGENTS.md §15: absurd values render: a pending count that is not a reading falls back to the busy-time line (here
/// none), an absurd share, pause code or time left counts as not known; nothing panics, in both themes.
#[test]
fn absurd_relabel_values_render_as_not_known_in_both_themes() {
    for look in [DARK, LIGHT] {
        for pending in [f64::NAN, f64::INFINITY, -1.0, 1e300] {
            let absurd = Progress {
                pending: Some(pending),
                ..Progress::running()
            };
            assert_eq!(
                relabel_line(&relabel_card(look, 0.0, absurd)),
                None,
                "{pending}"
            );
        }
        let absurd = Progress {
            done: Some(f64::NAN),
            pending: Some(38_000.0),
            pause: Some(7.5),
            time_left: Some(f64::INFINITY),
        };
        assert_eq!(
            relabel_line(&relabel_card(look, 0.0, absurd)).unwrap_or_default(),
            "Updating the stored seconds to the new workload rules: in progress, time left not known yet."
        );
        let beyond = Progress {
            done: Some(-5.0),
            time_left: Some(1e12),
            ..Progress::running()
        };
        assert_eq!(
            relabel_line(&relabel_card(look, 0.0, beyond)).unwrap_or_default(),
            "Updating the stored seconds to the new workload rules: in progress, time left not known yet."
        );
    }
}

/// The rectangle of the Collector's cost figure `column`.
fn cost_at(h: &Harness<'static, App>, column: &str) -> egui::Rect {
    h.get_by_label(&perfy::ui::pages::sensors::cost_name("Collector", column))
        .rect()
}

/// The longest line (a pause, an estimate and the busy time) wraps inside its card in a 640 pt window, in both
/// themes; and, BC-2851 (LV-05, option B), the card fits the window: its figures go one per line, the
/// budget beside the mean (the card was as wide as its row of columns, past the window).
#[test]
fn the_relabel_line_wraps_in_a_narrow_window() {
    for look in [DARK, LIGHT] {
        let progress = Progress {
            pause: Some(3.0),
            time_left: Some(3.0 * 86_400.0 + 5_000.0),
            ..Progress::running()
        };
        let mut h = relabel_card(look, 49.3, progress);
        h.set_size(egui::vec2(640.0, 8000.0));
        h.run();
        let node = h.get_by_label(perfy::ui::pages::sensors::RELABEL_NAME);
        let r = node.accesskit_node().bounding_box().expect("bounds");
        let card = h
            .get_by_label("Card: Perfy's own cost")
            .accesskit_node()
            .bounding_box()
            .expect("bounds");
        let line = value_of(&h, perfy::ui::pages::sensors::RELABEL_NAME);
        assert!(
            r.x0 >= card.x0 && r.x1 <= card.x1 && r.y1 - r.y0 > 20.0,
            "{r:?} in {card:?}: {line}"
        );
        assert!(card.x1 <= 641.0, "the card ends at {}", card.x1);
        let (mean, budget, memory) = (
            cost_at(&h, "Mean, 15 min"),
            cost_at(&h, "budget"),
            cost_at(&h, "Private memory"),
        );
        assert!(
            budget.y_range().intersects(mean.y_range()) && memory.top() > mean.bottom(),
            "one figure per line: mean {mean:?}, budget {budget:?}, memory {memory:?}"
        );
        h.set_size(egui::vec2(1600.0, 8000.0));
        h.run();
        let (mean, memory) = (cost_at(&h, "Mean, 15 min"), cost_at(&h, "Private memory"));
        assert!(
            memory.y_range().intersects(mean.y_range()),
            "one row of columns at 1600 pt"
        );
        assert!(line.contains("about 3\u{a0}d 1\u{a0}h left"), "{line}");
    }
}

/// The rough time left rounds to the minute below an hour, to 5 min below a day, then to the hour.
#[test]
fn the_time_left_is_rounded_to_what_an_estimate_can_say() {
    use perfy::ui::pages::sensors::rough_time_left;
    let sp = '\u{a0}';
    assert_eq!(
        [
            30.0,
            61.0,
            2_400.0,
            3_590.0,
            12_000.0,
            12_200.0,
            86_000.0,
            90_000.0,
            3.0 * 86_400.0
        ]
        .map(rough_time_left),
        [
            "less than a minute".to_owned(),
            format!("about 2{sp}min"),
            format!("about 40{sp}min"),
            format!("about 1{sp}h"),
            format!("about 3{sp}h 20{sp}min"),
            format!("about 3{sp}h 25{sp}min"),
            format!("about 23{sp}h 55{sp}min"),
            format!("about 1{sp}d 1{sp}h"),
            format!("about 3{sp}d"),
        ]
    );
}
