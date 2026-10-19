//! Behaviour tests of the "Perfy's own cost" card on Sensors & coverage (SELF-COST-CARD), through AccessKit, in dark
//! and light themes: the collector's CPU time in ms/s now, its mean and p95 over the window's ring, the shares of
//! one core and of the whole CPU, the DEC-81 budget tone, missing data and absurd values.

mod common;

use common::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::App;
use perfy::ui::format::NumberStyle;
use perfy::ui::local::{AgentOffer, FixedLocal, LocalFacts};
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
        pawnio: Exposure::NotExposed,
    });
    let mut h = harness(app_with_local(
        Box::new(InlineFeed::new(trace_source())),
        look,
        Box::new(local),
    ));
    h.run();
    open(&mut h, "Sensors & coverage");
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
/// (1.4 %) and of the whole CPU on 32 logical processors (0.04 %), and its memory, in both themes.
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
        assert_eq!(cost_of(&h, "Of one core"), pct("1.4"));
        assert_eq!(cost_of(&h, "Of the whole CPU"), pct("0.04"));
        let memory = cost_of(&h, "Memory");
        assert_eq!(
            memory,
            profile(look).quantity(Unit::Byte, "self.mem.private", bytes)
        );
        assert!(memory.contains("MiB"), "{memory}");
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
    assert_eq!(cost_of(&h, "Of one core"), "1.4\u{a0}%");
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
            "Of one core",
            "Of the whole CPU",
            "Memory",
        ] {
            assert_eq!(cost_of(&h, column), DASH, "{column}");
        }
        assert!(!has_value(&h, "Perfy cost: Broker: CPU now"));
        assert!(!has_value(&h, "Perfy cost: Agent: CPU now"));
        tall(&mut h);
        assert!(
            h.query_by_label_contains("The broker's and the agent's cost is not shown")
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
            for column in ["CPU now", "Of one core", "Of the whole CPU", "Memory"] {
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
            "Of which up to {}\u{a0}ms/s for the relabel after a classifier upgrade",
            styled(look, "40.0")
        );
        assert_eq!((idle, line.starts_with(&expected)), (false, true), "{line}");
    }
}
