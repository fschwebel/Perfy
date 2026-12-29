//! POWER-COVERAGE regression test (BC-1130, BC-1106): the estimated energy of one stored fixture is the same in every
//! view and on every tier. A real store holds 1 h of CPU 100 W and graphics card 200 W, a 10 min gap and 30 min of
//! 50 W and 20 W; the window's own flow (`power::Asked`, `Grid`, `query_means_in_parts`, `derive`) reads it over the
//! 2 h, day, 7-day, 31-day, 60-day and 366-day ranges, Now's today and a session, from the raw, minute and hour tiers
//! (and from the minute and hour tiers alone once raw data is past retention). Every energy is within 1 % of the hand
//! value (444.761 Wh), and the local day holds all of it.
//!
//! The answers are built from the store as the collector's `QuerySeriesCoverage` handler builds them (the collector is
//! a binary, not a library): the store's columns with their mean, sample count and the series period.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy::ui::format::FormatProfile;
use perfy::ui::power::{self, Answer, Card, Derived, Grid, Sources};
use perfy::ui::source::{ColumnMeans, query_means_in_parts};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::power::{Psu, Tier as Certification};
use perfy_model::time::Timestamp;
use perfy_store::db::{Access, open};
use perfy_store::query::{Tier as StoreTier, query_series};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use perfy_wire::ui::{
    Column, Gap, GapReason, SampleCounts, SeriesData, SeriesEnvelope, SeriesQuery, Tier,
};

/// Commits on `w`'s connection no longer wait for the disk (`synchronous=OFF` in place of the store's `FULL`): this
/// test checks what the store holds, not its durability (BC-3334). The rows and what a reader sees stay the same.
fn no_flush(w: &Writer) {
    w.connection()
        .pragma_update(None, "synchronous", "OFF")
        .expect("synchronous");
}

const S: i64 = 1_000_000;

/// 2026-09-15 09:00:00 UTC (11:00 in Berlin): bucket-aligned.
const ALIGNED: i64 = 1_789_462_800;
/// 2026-09-15 09:59:53 UTC: every phase edge falls inside a minute and an hour bucket.
const MISALIGNED: i64 = 1_789_466_393;

struct Fixture {
    w: Writer,
    s: Sources,
    t0: i64,
    _dir: TestDir,
}

/// A 1000 W 80 PLUS Titanium power supply.
fn psu() -> Psu {
    Psu::tier(Certification::Titanium, 1000.0).expect("a 1000 W Titanium power supply")
}

/// Phase 1: ticks t0+1..=t0+3600 (a sample at t covers (t - 1 s, t]), CPU 100 W at 50 % load and the card 200 W at
/// 90 %; a 600 s gap; phase 2: ticks t0+4201..=t0+6000, CPU 50 W at 15 %, card 20 W at 10 %. The card's group ticks
/// 0.4 s after the CPU's.
fn fixture(label: &str, t0: i64) -> Fixture {
    let dir = TestDir::new(label);
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::resume(
        conn,
        StagePolicy {
            interval_us: 3600 * S,
            ..StagePolicy::default()
        },
    )
    .expect("writer");
    no_flush(&w);
    w.register_group(GroupId(1), "cpu", S).expect("group");
    w.register_group(GroupId(2), "gpu", S).expect("group");
    let gpu = EntityKey::gpu("PCI\\VEN_1002&DEV_7550&SUBSYS_0&REV_C0\\4&0&0&0008").expect("key");
    let cpu = EntityKey::parse("cpu/pkg0").expect("entity");
    let mut series = |m: &str, e: &EntityKey, src: &str, g: u16| {
        w.register_series(
            &perfy_model::metrics::desc(m, e.clone(), src).expect("catalogued"),
            GroupId(g),
            Timestamp::from_secs(t0 - 10),
        )
        .expect("series")
    };
    let ppt = series("cpu.ppt", &cpu, "rmsdk", 1);
    let busy = series("cpu.busy", &cpu, "pdh-cpu", 1);
    let board = series("gpu.power.board", &gpu, "adlx", 2);
    let util = series("gpu.util", &gpu, "adlx", 2);
    let frame = |g: u16, tick_us: i64, values: &[(SeriesId, f64)]| GroupFrame {
        group: GroupId(g),
        tick: Timestamp::from_micros(tick_us),
        samples: values
            .iter()
            .map(|(id, v)| {
                (
                    *id,
                    Sample {
                        value: Some(*v),
                        flags: SampleFlags::NONE,
                    },
                )
            })
            .collect(),
    };
    for i in (1..=3600).chain(4201..=6000) {
        let (c, l, g, u) = if i <= 3600 {
            (100.0, 0.5, 200.0, 0.9)
        } else {
            (50.0, 0.15, 20.0, 0.10)
        };
        let t = (t0 + i) * S;
        w.accept(&frame(1, t, &[(ppt, c), (busy, l)]))
            .expect("frame");
        w.accept(&frame(2, t + 400_000, &[(board, g), (util, u)]))
            .expect("frame");
    }
    w.stage().expect("stage");
    let s = Sources {
        cpu: vec![ppt],
        cpu_package: 0,
        more_cpus: Vec::new(),
        cpu_loads: vec![(busy, 0)],
        intel: false,
        cards: vec![Card {
            entity: gpu.as_str().to_owned(),
            name: "Card".to_owned(),
            power: Some(board),
            load: Some(util),
        }],
    };
    Fixture {
        w,
        s,
        t0,
        _dir: dir,
    }
}

fn wire_tier(t: StoreTier) -> Tier {
    match t {
        StoreTier::Raw => Tier::Raw,
        StoreTier::L1 => Tier::Minute,
        StoreTier::L2 => Tier::Hour,
    }
}

/// One wire query answered from the store, as the collector's `QuerySeriesCoverage` handler answers it.
fn ask(fx: &Fixture, q: &SeriesQuery) -> Answer {
    let mut tier = Tier::Raw;
    let mut series = Vec::new();
    let mut means = Vec::new();
    let mut counts = Vec::new();
    for id in &q.ids {
        let r = query_series(
            fx.w.connection(),
            Some(fx.w.block()),
            *id,
            q.from,
            q.to,
            u32::from(q.px),
        )
        .expect("query");
        let t = wire_tier(r.tier);
        if (t as u8) > (tier as u8) {
            tier = t;
        }
        series.push(SeriesEnvelope {
            id: *id,
            columns: r
                .columns
                .iter()
                .map(|c| Column {
                    index: u16::try_from(c.index).expect("index"),
                    first: c.first as f32,
                    min: c.min as f32,
                    max: c.max as f32,
                    last: c.last as f32,
                })
                .collect(),
            gaps: r
                .gaps
                .iter()
                .map(|g| Gap {
                    from: g.from,
                    to: g.to,
                    reason: GapReason::Unknown,
                })
                .collect(),
        });
        means.push(
            r.columns
                .iter()
                .map(|c| (c.mean as f32).clamp(c.min as f32, c.max as f32))
                .collect(),
        );
        counts.push(SampleCounts {
            period_us: u64::try_from(r.period_us).expect("period"),
            samples: r
                .columns
                .iter()
                .map(|c| u32::try_from(c.count).unwrap_or(u32::MAX).max(1))
                .collect(),
        });
    }
    Ok((
        SeriesData { tier, series },
        ColumnMeans {
            means,
            counts: Some(counts),
            not_read: Default::default(),
        },
    ))
}

/// What the session answers to a `Command::QueryMeans` of `grid` (in parts over 8 192 columns).
fn answer(fx: &Fixture, grid: &Grid) -> Answer {
    query_means_in_parts(&grid.query(&fx.s.all_ids()), |q| ask(fx, q))
}

/// The History flow over `[from, to)` in at most `max_px` columns: the base grid, asked again in wider columns while
/// the answer comes from a coarser tier (N6 F3), then derived over the range.
fn view(fx: &Fixture, from: Timestamp, to: Timestamp, max_px: u16) -> (Grid, Tier, Derived) {
    let p = FormatProfile::day_first();
    let mut asked = power::Asked::default();
    let base = Grid::of(from, to, max_px);
    for request in 1..6u64 {
        let grid = Grid::at_least(from, to, max_px, asked.floor_us(&base));
        let key = (grid, fx.s.all_ids());
        if !asked.wants(&key) {
            break;
        }
        asked.sent(request, key, base);
        assert!(asked.accept(request, &answer(fx, &grid)));
    }
    let ((grid, _), result) = asked.answer().expect("an answer is kept").clone();
    let (data, means) = result.expect("answered");
    let d = power::derive(&psu(), &fx.s, &grid, (from, to), &data, &means, &p);
    (grid, data.tier, d)
}

/// The hand value: phase 1 is 360 W DC (100 + 200 + the 60 W allowance at 90 % load), 36 % of 1000 W, efficiency
/// .94 + .02 x .16 / .3, for an hour; phase 2 is 120 W DC (50 + 20 + 50 W at 15 %), 12 %, efficiency
/// .90 + .04 x .02 / .1, for half an hour: 378.682 + 66.079 = 444.761 Wh.
fn expected_wh() -> f64 {
    360.0 / (0.94 + 0.02 * 0.16 / 0.3) + 120.0 / (0.90 + 0.04 * 0.02 / 0.1) * 0.5
}

/// The hand value checked against the model, so that a change of the curve or the allowance names itself.
#[test]
fn the_hand_value_is_the_models() {
    let wall = |cpu: f64, gpu: f64, load: f64| {
        perfy_model::power::estimate(
            &psu(),
            &perfy_model::power::Inputs {
                cpu_w: Some(cpu),
                gpu_w: vec![Some(gpu)],
                load: Some(load),
            },
        )
        .expect("an estimate")
        .wall_w
    };
    let hand = wall(100.0, 200.0, 0.9) + wall(50.0, 20.0, 0.15) * 0.5;
    assert!((hand - expected_wh()).abs() < 1e-9, "{hand}");
    assert!((expected_wh() - 444.761).abs() < 1e-3);
}

fn wh(d: &Derived) -> f64 {
    d.total.joules / 3600.0
}

/// Checks one view: within 1 % of `expected`, not approximate, and one local day holding all of it.
fn check(label: &str, tier: Tier, d: &Derived, expected: f64) -> f64 {
    let e = wh(d);
    assert!(
        (e / expected - 1.0).abs() < 0.01,
        "{label} ({tier:?}): {e:.3} Wh, expected {expected:.3} Wh"
    );
    assert!(!d.approximate, "{label}");
    assert_eq!(d.days.len(), 1, "{label}: {:?}", d.days);
    assert!(
        (d.days[0].1.joules - d.total.joules).abs() < 1e-6,
        "{label}: the local day holds the whole energy"
    );
    e
}

/// Every range of History, Now's today and a session, on fresh data (raw, minute and hour tiers).
fn every_view(label: &str, t0: i64) {
    let fx = fixture(label, t0);
    let p = FormatProfile::day_first();
    let ts = |s: i64| Timestamp::from_secs(t0 + s);
    let day = 86_400;
    let cases = [
        ("2 h", ts(-1203), ts(7197)),
        ("day", ts(-40_000), ts(46_400)),
        ("7 days", ts(-3 * day - 17), ts(4 * day)),
        ("31 days", ts(-15 * day - 17), ts(16 * day)),
        ("60 days", ts(-30 * day - 17), ts(30 * day)),
        ("366 days", ts(-200 * day - 17), ts(166 * day)),
    ];
    let mut energies = Vec::new();
    let mut tiers = Vec::new();
    for (range, from, to) in cases {
        let (_, tier, d) = view(&fx, from, to, 1024);
        energies.push(check(&format!("{label} {range}"), tier, &d, expected_wh()));
        tiers.push(tier);
    }
    for tier in [Tier::Raw, Tier::Minute, Tier::Hour] {
        assert!(
            tiers.contains(&tier),
            "{label}: no {tier:?} answer in {tiers:?}"
        );
    }
    // A session over the data (Sessions asks at most 1 024 columns over its span).
    let (_, tier, d) = view(&fx, ts(0), ts(6000), 1024);
    energies.push(check(&format!("{label} session"), tier, &d, expected_wh()));
    // Now: the local day up to the latest tick.
    let latest = ts(6000);
    let grid = power::today_grid(&p, Some(latest)).expect("a grid");
    let today = power::today_energy(&p, latest, &psu(), &fx.s, &grid, &answer(&fx, &grid))
        .expect("today's energy");
    let e = today.joules / 3600.0;
    assert!(
        (e / expected_wh() - 1.0).abs() < 0.01,
        "{label} today: {e:.3} Wh"
    );
    energies.push(e);
    // The same data gives the same energy in every view.
    let (lo, hi) = energies
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), e| (lo.min(*e), hi.max(*e)));
    assert!(
        (hi - lo) / expected_wh() < 0.01,
        "{label}: {lo:.3} to {hi:.3} Wh across the views {energies:?}"
    );
    let _ = fx.t0;
}

#[test]
fn every_view_gives_the_same_energy_on_aligned_data() {
    every_view("power-tiers-aligned", ALIGNED);
}

#[test]
fn every_view_gives_the_same_energy_on_misaligned_data() {
    every_view("power-tiers-misaligned", MISALIGNED);
}

/// Past the raw retention (the daily job 40 days later), the short ranges are answered from minute buckets and the
/// long ones from hour buckets, with the same energy; 15 minutes inside phase 1 hold a quarter of its hour.
#[test]
fn ranges_past_the_raw_retention_give_the_same_energy() {
    for (label, t0) in [
        ("power-tiers-old-aligned", ALIGNED),
        ("power-tiers-old-misaligned", MISALIGNED),
    ] {
        let mut fx = fixture(label, t0);
        let now = Timestamp::from_secs(t0 + 40 * 86_400);
        fx.w.seal_due(now).expect("seal");
        fx.w.run_daily(now, &perfy_store::jobs::JobPolicy::default())
            .expect("daily job");
        let ts = |s: i64| Timestamp::from_secs(t0 + s);
        let day = 86_400;
        let mut tiers = Vec::new();
        for (range, from, to) in [
            ("2 h", ts(-1203), ts(7197)),
            ("session", ts(0), ts(6000)),
            ("7 days", ts(-3 * day - 17), ts(4 * day)),
            ("31 days", ts(-15 * day - 17), ts(16 * day)),
            ("60 days", ts(-30 * day - 17), ts(30 * day)),
            ("366 days", ts(-200 * day - 17), ts(166 * day)),
        ] {
            let (_, tier, d) = view(&fx, from, to, 1024);
            check(&format!("{label} {range}"), tier, &d, expected_wh());
            tiers.push(tier);
        }
        assert!(!tiers.contains(&Tier::Raw), "{label}: {tiers:?}");
        assert!(tiers.contains(&Tier::Minute) && tiers.contains(&Tier::Hour));
        let phase1 = 360.0 / (0.94 + 0.02 * 0.16 / 0.3);
        let (_, tier, d) = view(&fx, ts(1003), ts(1903), 1024);
        check(&format!("{label} 15 min"), tier, &d, phase1 * 0.25);
    }
}

/// BC-3334 (item 560): every store writer of perfy's tests commits without a flush ([`no_flush`] after it) or says
/// why it keeps `FULL`; a new test writer that forgets it fails here, not only slowly.
#[test]
fn every_test_writer_commits_without_a_flush_or_says_why_not() {
    use perfy_testkit::sources::{flushing_store_writers, rust_files};
    let sources = rust_files(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        &["src", "tests"],
    );
    assert!(
        sources.iter().any(|s| s.path == "tests/power_tiers.rs"),
        "the scan reads the crate's sources"
    );
    let found = flushing_store_writers(&sources, &["Writer::new", "Writer::resume"], &[]);
    assert_eq!(
        found,
        Vec::<String>::new(),
        "call no_flush after each writer below, or mark it `// keeps FULL: <reason>` on its line or the 3 lines above (docs/dev/testing.md section 4)"
    );
}
