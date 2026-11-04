//! Behaviour of `ScenarioBuilder` and of the named synthetic scenarios.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::metrics;
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_replay::replay::ReplaySource;
use perfy_replay::scenario::scenarios::{self, DGPU_BYTES, FAST, SLOW, START};
use perfy_replay::scenario::{ScenarioBuilder, ScenarioError, Signal};
use perfy_replay::trace::{Origin, Trace};
use perfy_testkit::{check, golden};

mod fixtures;

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// BC-49: the start constants are the date their documentation names, 2026-09-23T10:00:00Z.
#[test]
fn the_scenario_start_is_the_documented_date() {
    assert_eq!(days_from_civil(1970, 1, 1), 0);
    assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    let documented = Timestamp::from_secs(days_from_civil(2026, 9, 23) * 86_400 + 10 * 3_600);
    assert_eq!(START, documented);
    assert_eq!(fixtures::START, documented);
}
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

const SECOND: i64 = 1_000_000;
/// Largest committed trace (docs/dev/testing.md §5).
const MAX_FIXTURE_BYTES: usize = 1_000_000;

fn build(b: Result<ScenarioBuilder, ScenarioError>) -> Trace {
    b.expect("scenario").build().expect("builds")
}

/// `(second, value, flags)` of the series with this metric, in tick order.
fn values(trace: &Trace, metric: &str) -> Vec<(i64, Option<f64>, SampleFlags)> {
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric)
        .unwrap_or_else(|| panic!("no series {metric}"))
        .id;
    trace
        .frames
        .iter()
        .flat_map(|f| {
            f.samples
                .iter()
                .filter(move |(s, _)| *s == id)
                .map(move |(_, v)| (f.tick.micros_since(START) / SECOND, v.value, v.flags))
        })
        .collect()
}

fn in_window(series: &[(i64, Option<f64>, SampleFlags)], from: i64, to: i64) -> Vec<f64> {
    series
        .iter()
        .filter(|(t, _, _)| (from..to).contains(t))
        .map(|(_, v, _)| v.expect("value"))
        .collect()
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn named_scenarios_are_synthetic_with_a_one_line_reason() {
    let all = scenarios::all().expect("scenarios");
    let names: BTreeSet<&str> = all.iter().map(|b| b.name()).collect();
    assert_eq!(names.len(), all.len(), "names are unique");
    for b in &all {
        let reason = b.reason();
        assert!(
            reason.starts_with("unsafe: ") || reason.starts_with("impractical: "),
            "{}: {reason}",
            b.name()
        );
        assert!(!reason.contains('\n'));
        let trace = b.build().expect("builds");
        assert_eq!(trace.header.origin, Origin::Synthetic);
        assert_eq!(trace.header.note, format!("{}: {reason}", b.name()));
    }
}

#[test]
fn named_scenarios_are_deterministic_and_fit_the_fixture_limit() {
    for b in scenarios::all().expect("scenarios") {
        let first = b.build().expect("builds").to_bytes().expect("encodes");
        let second = b
            .clone()
            .build()
            .expect("builds")
            .to_bytes()
            .expect("encodes");
        assert_eq!(first, second, "{}", b.name());
        assert!(
            first.len() <= MAX_FIXTURE_BYTES,
            "{}: {} bytes",
            b.name(),
            first.len()
        );
    }
}

/// Every series of the named scenarios is in the metric catalogue (docs/design/metrics.md) with the
/// catalogue's unit, kind, resolution, source and entity form.
#[test]
fn every_scenario_series_is_in_the_catalogue() {
    for b in scenarios::all().expect("scenarios") {
        let trace = b.build().expect("builds");
        for s in &trace.header.series {
            if let Err(e) = metrics::check(&s.desc) {
                panic!("{}: {e}", b.name());
            }
        }
    }
}

/// A summary of every named scenario with a hash of its bytes, so that any change to a scenario shows
/// up as a reviewed golden diff.
#[test]
fn named_scenarios_match_their_golden_summary() {
    let mut out = String::new();
    for b in scenarios::all().expect("scenarios") {
        let trace = b.build().expect("builds");
        let bytes = trace.to_bytes().expect("encodes");
        writeln!(out, "{}", trace.header.note).expect("write");
        writeln!(
            out,
            "  frames {}, bytes {}, fnv1a {:016x}",
            trace.frames.len(),
            bytes.len(),
            fnv1a(&bytes)
        )
        .expect("write");
        for s in &trace.header.series {
            let samples = values(&trace, s.desc.key.metric.as_str());
            let valid: Vec<f64> = samples.iter().filter_map(|(_, v, _)| *v).collect();
            let min = valid.iter().copied().fold(f64::INFINITY, f64::min);
            let max = valid.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let flags = samples
                .iter()
                .fold(SampleFlags::NONE, |acc, (_, _, f)| acc.with(*f));
            writeln!(
                out,
                "  {} {} {} [{}] group {}: {} valid, {} missing, min {min:.6e}, max {max:.6e}, flags {:#04x}",
                s.id.0,
                s.desc.key.metric.as_str(),
                s.desc.key.entity.as_str(),
                s.desc.unit.symbol(),
                s.group.0,
                valid.len(),
                samples.len() - valid.len(),
                flags.bits()
            )
            .expect("write");
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/scenarios.txt");
    golden::assert_text(&path, &out);
}

#[test]
fn tctl_95c_holds_95_degrees_for_120_seconds_under_full_load() {
    let t = build(scenarios::tctl_95c());
    let tctl = values(&t, "cpu.tctl");
    let hot: Vec<i64> = tctl
        .iter()
        .filter(|(_, v, _)| *v == Some(95.0))
        .map(|(s, _, _)| *s)
        .collect();
    assert_eq!(hot, (60..180).collect::<Vec<_>>());
    let busy = in_window(&values(&t, "cpu.busy"), 60, 180);
    assert!(busy.iter().all(|b| (0.97..=1.0).contains(b)), "{busy:?}");
    let ppt = in_window(&values(&t, "cpu.ppt"), 60, 180);
    assert!(ppt.iter().all(|p| (169.5..=170.5).contains(p)), "{ppt:?}");
    let limit = in_window(&values(&t, "cpu.ppt.limit"), 0, 300);
    assert!(limit.iter().all(|l| *l == 200.0));
    let clock = in_window(&values(&t, "cpu.freq.actual"), 0, 300);
    assert!(
        clock[..60].iter().all(|f| *f >= 5.18e9),
        "boost before the limit"
    );
    assert!(
        clock[105..180].iter().all(|f| *f <= 4.62e9),
        "throttled to 4.6 GHz"
    );
}

#[test]
fn vram_spill_game_fills_vram_and_grows_shared_memory() {
    let t = build(scenarios::vram_spill_game());
    let dedicated = in_window(&values(&t, "gpu.vram.dedicated"), 60, 300);
    assert!(
        dedicated
            .iter()
            .all(|v| (*v / DGPU_BYTES - 0.987).abs() < 1e-9)
    );
    let shared = values(&t, "gpu.vram.shared");
    assert_eq!(shared[60].1, Some(0.4e9));
    assert_eq!(shared[240].1, Some(2.6e9));
    let g = in_window(&values(&t, "gpu.util.3d"), 0, 300);
    let mean_g = g.iter().sum::<f64>() / g.len() as f64;
    assert!((mean_g - 0.80).abs() < 0.01, "{mean_g}");
    let p50 = in_window(&values(&t, "frame.time.p50"), 60, 300);
    let p99 = in_window(&values(&t, "frame.time.p99"), 60, 300);
    let ratio = p99.iter().sum::<f64>() / p50.iter().sum::<f64>();
    assert!((3.0..=3.4).contains(&ratio), "{ratio}");
}

#[test]
fn retransmit_storm_lasts_one_minute() {
    let t = build(scenarios::retransmit_storm());
    let r = values(&t, "net.tcp.retransmits");
    let storm: Vec<i64> = r
        .iter()
        .filter(|(_, v, _)| v.is_some_and(|v| v >= 1000.0))
        .map(|(s, _, _)| *s)
        .collect();
    assert_eq!(storm, (60..120).collect::<Vec<_>>());
    assert!(r.iter().all(|(_, v, _)| v.is_some_and(|v| v >= 0.0)));
}

#[test]
fn sensor_dropout_marks_missing_values_with_their_flags() {
    let t = build(scenarios::sensor_dropout());
    let hotspot = values(&t, "gpu.temp.hotspot");
    let missing = |flag: SampleFlags| -> Vec<i64> {
        hotspot
            .iter()
            .filter(|(_, v, f)| v.is_none() && *f == flag)
            .map(|(s, _, _)| *s)
            .collect()
    };
    assert_eq!(
        missing(SampleFlags::SOURCE_ERROR),
        (60..90).collect::<Vec<_>>()
    );
    assert_eq!(missing(SampleFlags::STALE), (150..155).collect::<Vec<_>>());
    let disk = values(&t, "disk.temp");
    let ticks: Vec<i64> = disk.iter().map(|(s, _, _)| *s).collect();
    assert_eq!(
        ticks,
        (0..300).step_by(30).collect::<Vec<_>>(),
        "30 s slow lane"
    );
    let gaps: Vec<i64> = disk
        .iter()
        .filter(|(_, v, _)| v.is_none())
        .map(|(s, _, _)| *s)
        .collect();
    assert_eq!(gaps, vec![90, 120]);
}

#[test]
fn threshold_flapping_crosses_the_threshold_every_four_seconds() {
    let t = build(scenarios::threshold_flapping());
    let busy = in_window(&values(&t, "cpu.busy"), 0, 300);
    assert!(busy.iter().all(|b| *b == 0.55 || *b == 0.65));
    let crossings = busy
        .windows(2)
        .filter(|w| (w[0] < 0.60) != (w[1] < 0.60))
        .count();
    assert_eq!(crossings, 300 / 4 - 1);
}

#[test]
fn a_scenario_replays_one_tick_per_second() {
    let trace = build(scenarios::sensor_dropout());
    let source = ReplaySource::from_trace(&trace).expect("replay");
    let clock = source.clock();
    let ticks: Vec<_> = source.map(|t| t.expect("tick")).collect();
    assert_eq!(ticks.len(), 300);
    assert_eq!(
        ticks[30].frames.len(),
        2,
        "fast and slow groups share tick 30"
    );
    use perfy_model::time::Clock;
    assert_eq!(
        clock.now_utc(),
        Timestamp::from_secs(START.micros() / SECOND + 299)
    );
}

fn desc(metric: &str) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("test").expect("source"),
        },
        unit: Unit::Ratio,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1e-4).expect("resolution"),
        counter_bits: None,
    }
}

fn invalid(result: Result<impl std::fmt::Debug, ScenarioError>) -> &'static str {
    match result {
        Err(ScenarioError::Invalid(what)) => what,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

#[test]
fn builder_requires_a_name_and_a_one_line_reason() {
    let ok = "impractical: test";
    assert!(invalid(ScenarioBuilder::new("Bad Name", ok, START, 10)).contains("name"));
    assert!(invalid(ScenarioBuilder::new("", ok, START, 10)).contains("name"));
    assert!(invalid(ScenarioBuilder::new("x", "", START, 10)).contains("reason"));
    assert!(invalid(ScenarioBuilder::new("x", "two\nlines", START, 10)).contains("reason"));
    assert!(invalid(ScenarioBuilder::new("x", "température", START, 10)).contains("reason"));
    let long: &'static str = "r".repeat(300).leak();
    assert!(invalid(ScenarioBuilder::new("x", long, START, 10)).contains("too long"));
}

#[test]
fn builder_checks_duration_start_and_groups() {
    let ok = "impractical: test";
    assert!(invalid(ScenarioBuilder::new("x", ok, START, 0)).contains("duration"));
    assert!(invalid(ScenarioBuilder::new("x", ok, START, 86_401)).contains("duration"));
    let half = Timestamp::from_micros(START.micros() + SECOND / 2);
    assert!(invalid(ScenarioBuilder::new("x", ok, half, 10)).contains("whole second"));
    let late = Timestamp::from_micros(i64::MAX - i64::MAX % SECOND);
    assert!(invalid(ScenarioBuilder::new("x", ok, late, 10)).contains("last timestamp"));

    let start = Timestamp::from_secs(7);
    let mut b = ScenarioBuilder::new("x", ok, start, 10).expect("builder");
    assert!(invalid(b.group(FAST, 0).map(|_| ())).contains("period"));
    assert!(invalid(b.group(FAST, 2 * SECOND).map(|_| ())).contains("grid"));
    b.group(SLOW, SECOND).expect("group 2");
    assert!(invalid(b.group(FAST, SECOND).map(|_| ())).contains("increasing"));
}

#[test]
fn builder_checks_series_and_signals() {
    let mut b = ScenarioBuilder::new("x", "impractical: test", START, 10).expect("builder");
    b.group(FAST, SECOND).expect("group");
    assert!(invalid(b.series(SLOW, desc("a"), Signal::constant(1.0))).contains("undeclared"));
    b.series(FAST, desc("a"), Signal::constant(1.0))
        .expect("first");
    assert!(invalid(b.series(FAST, desc("a"), Signal::constant(2.0))).contains("duplicate"));
    let bad = [
        Signal::constant(f64::NAN),
        Signal::ramp(0.0, 1.0, 5.0, 5.0),
        Signal::steps(&[]),
        Signal::steps(&[(2.0, 1.0), (1.0, 0.0)]),
        Signal::square(0.0, 1.0, 0.0, 1.0, 0.0),
        Signal::constant(1.0).jitter(-1.0),
        Signal::constant(1.0).clamp(1.0, 0.0),
        Signal::constant(1.0).dropout(3.0, 3.0, SampleFlags::STALE),
    ];
    for (i, signal) in bad.into_iter().enumerate() {
        let metric = format!("bad{i}");
        assert!(b.series(FAST, desc(&metric), signal).is_err(), "case {i}");
    }
}

#[test]
fn series_ids_follow_declaration_order() {
    let mut b = ScenarioBuilder::new("x", "impractical: test", START, 2).expect("builder");
    b.group(FAST, SECOND).expect("group");
    let a = b.series(FAST, desc("a"), Signal::constant(0.0)).expect("a");
    let z = b.series(FAST, desc("z"), Signal::constant(0.0)).expect("z");
    assert_eq!((a.0, z.0), (1, 2));
    let trace = b.build().expect("builds");
    assert_eq!(trace.frames.len(), 2);
    assert!(
        trace
            .frames
            .iter()
            .all(|f| f.group == GroupId(1) && f.samples.len() == 2)
    );
}

#[test]
fn jittered_values_stay_within_their_bounds() {
    check("scenario-jitter-bounds", 300, |rng, _| {
        let base = (rng.unit_f64() - 0.5) * 1e6;
        let jitter = rng.unit_f64() * 100.0;
        let mut b =
            ScenarioBuilder::new("j", "impractical: test", START, 60).map_err(|e| e.to_string())?;
        b.group(FAST, SECOND).map_err(|e| e.to_string())?;
        b.series(FAST, desc("a"), Signal::constant(base).jitter(jitter))
            .map_err(|e| e.to_string())?;
        let trace = b.build().map_err(|e| e.to_string())?;
        for (_, v, _) in values(&trace, "a") {
            let v = v.ok_or("missing value")?;
            if (v - base).abs() > jitter {
                return Err(format!("{v} outside {base} ± {jitter}"));
            }
        }
        Ok(())
    });
}

#[test]
fn shapes_follow_their_definition() {
    let mut b = ScenarioBuilder::new("shapes", "impractical: test", START, 10).expect("builder");
    b.group(FAST, SECOND).expect("group");
    b.series(FAST, desc("ramp"), Signal::ramp(0.0, 10.0, 2.0, 7.0))
        .expect("ramp");
    b.series(
        FAST,
        desc("steps"),
        Signal::steps(&[(3.0, 1.0), (6.0, 2.0)]),
    )
    .expect("steps");
    b.series(
        FAST,
        desc("square"),
        Signal::square(0.0, 1.0, 2.0, 1.0, 1.0),
    )
    .expect("square");
    b.series(
        FAST,
        desc("clamped"),
        Signal::ramp(-5.0, 5.0, 0.0, 10.0).clamp(-1.0, 1.0),
    )
    .expect("clamped");
    let t = b.build().expect("builds");
    let get = |m: &str| -> Vec<f64> {
        values(&t, m)
            .iter()
            .map(|(_, v, _)| v.expect("value"))
            .collect()
    };
    assert_eq!(
        get("ramp"),
        [0.0, 0.0, 0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 10.0, 10.0]
    );
    assert_eq!(
        get("steps"),
        [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0]
    );
    assert_eq!(
        get("square"),
        [0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0]
    );
    assert_eq!(
        get("clamped"),
        [-1.0, -1.0, -1.0, -1.0, -1.0, 0.0, 1.0, 1.0, 1.0, 1.0]
    );
}
