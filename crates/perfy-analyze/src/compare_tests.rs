use super::*;

const T: i64 = 1_791_115_200;

fn unit(i: i64, wall: f64, limiter: &str, coverage: f64) -> Unit {
    Unit {
        start: Timestamp::from_secs(T + i * 3600),
        end: Timestamp::from_secs(T + i * 3600 + 100),
        workload: Some(Workload::Build),
        label: Some("build".to_owned()),
        values: vec![(Metric::WallTime, wall), (Metric::CpuTemp, 80.0)],
        limiters: vec![(limiter.to_owned(), 90)],
        seconds: 100,
        coverage: Some(coverage),
        versions: vec![1],
    }
}

fn side(name: &str, units: Vec<Unit>) -> Side {
    let seconds = units.iter().map(|u| u.seconds).sum();
    Side {
        name: name.to_owned(),
        from: Timestamp::from_secs(T - 86_400),
        to: Timestamp::from_secs(T),
        units,
        mix: vec![(Workload::Build, seconds)],
        coolant_c: None,
    }
}

fn walls(name: &str, v: &[f64]) -> Side {
    side(
        name,
        v.iter()
            .enumerate()
            .map(|(i, w)| unit(i as i64, *w, "CPU_ALL", 0.95))
            .collect(),
    )
}

fn metric(c: &Comparison, m: Metric) -> &MetricComparison {
    c.metrics.iter().find(|x| x.metric == m).expect("metric")
}

#[test]
fn a_clear_speed_up_gives_a_difference_interval_below_zero() {
    let a = walls("before", &[100.0, 102.0, 98.0, 101.0, 99.0]);
    let b = walls("after", &[80.0, 82.0, 79.0, 81.0, 78.0]);
    let c = compare(&a, &b, "BUILD, label build");
    let m = metric(&c, Metric::WallTime);
    let (d, ci) = m.diff.expect("difference");
    assert!((d - (-20.0)).abs() < 1e-9);
    let (lo, hi) = ci.expect("interval");
    assert!(lo <= d && d <= hi && hi < 0.0, "{lo} {hi}");
    let (alo, ahi) = m.a.expect("a").ci.expect("interval");
    assert!(
        alo >= 98.0 && ahi <= 102.0,
        "an interval of means lies within the values"
    );
    assert!(c.comparable(), "{:?}", c.warnings);
}

#[test]
fn identical_sides_give_an_interval_around_zero() {
    let a = walls("A", &[10.0, 12.0, 11.0, 9.0]);
    let b = walls("B", &[10.0, 12.0, 11.0, 9.0]);
    let (d, ci) = metric(&compare(&a, &b, "all"), Metric::WallTime)
        .diff
        .expect("difference");
    let (lo, hi) = ci.expect("interval");
    assert_eq!(d, 0.0);
    assert!(lo < 0.0 && hi > 0.0, "{lo} {hi}");
}

#[test]
fn a_single_unit_gives_a_mean_without_an_interval() {
    let a = walls("A", &[10.0]);
    let b = walls("B", &[12.0, 13.0]);
    let m = metric(&compare(&a, &b, "all"), Metric::WallTime).clone();
    assert_eq!(m.a.expect("a").ci, None);
    assert!(m.b.expect("b").ci.is_some());
    assert_eq!(m.diff, Some((2.5, None)));
}

#[test]
fn the_same_inputs_always_give_the_same_intervals() {
    let a = walls("A", &[10.0, 12.0, 11.0, 9.0, 14.0]);
    let b = walls("B", &[8.0, 9.5, 11.0, 7.0]);
    assert_eq!(compare(&a, &b, "x"), compare(&a, &b, "x"));
}

#[test]
fn coverage_version_mix_and_coolant_differences_make_the_sides_not_comparable() {
    let a = walls("A", &[10.0, 11.0]);
    let mut b = walls("B", &[10.0, 11.0]);
    assert!(compare(&a, &b, "x").comparable());
    for u in &mut b.units {
        u.coverage = Some(0.5);
        u.versions = vec![2];
    }
    b.mix = vec![(Workload::Build, 100), (Workload::Game, 100)];
    let mut a2 = a.clone();
    a2.coolant_c = Some(30.0);
    b.coolant_c = Some(33.0);
    let c = compare(&a2, &b, "x");
    assert!(!c.comparable());
    let text = c.warnings.join("\n");
    for needle in [
        "Coverage differs",
        "Classifier versions differ",
        "Workload mix differs",
        "Coolant temperature differs",
    ] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
    assert!(
        compare(&a, &b, "x")
            .not_checked
            .iter()
            .any(|n| n.contains("coolant"))
    );
}

#[test]
fn limiter_shares_are_over_the_units_labelled_seconds() {
    let a = side(
        "A",
        vec![unit(0, 1.0, "CPU_ALL", 1.0), unit(1, 1.0, "CPU_1T", 1.0)],
    );
    let b = side("B", vec![unit(0, 1.0, "CPU_ALL", 1.0)]);
    let c = compare(&a, &b, "x");
    assert_eq!(
        c.limiters,
        [
            ("CPU_ALL".to_owned(), 0.45, 0.9),
            ("CPU_1T".to_owned(), 0.45, 0.0)
        ]
    );
}

/// Item 623 (A-08): the text's shares follow the one rounding rule: a side whose limiters cover its seconds adds up to
/// 100 % (three thirds read 33.3 % three times), a small share reads "under 0.1 %", one without a second "0.0 %".
#[test]
fn the_text_gives_the_limiter_shares_by_the_one_rounding_rule() {
    let unit = |limiters: &[(&str, u64)]| Unit {
        limiters: limiters
            .iter()
            .map(|(n, s)| ((*n).to_owned(), *s))
            .collect(),
        seconds: 30_000,
        ..unit(0, 1.0, "CPU_ALL", 1.0)
    };
    let a = side(
        "A",
        vec![unit(&[
            ("CPU_ALL", 10_000),
            ("CPU_1T", 10_000),
            ("GPU", 10_000),
        ])],
    );
    let b = side("B", vec![unit(&[("CPU_ALL", 29_990), ("CPU_1T", 10)])]);
    let text = compare(&a, &b, "x").render();
    let shares: Vec<&str> = text
        .lines()
        .skip_while(|l| !l.starts_with("Limiter shares"))
        .skip(1)
        .take(3)
        .collect();
    assert_eq!(
        shares,
        [
            "  CPU_ALL: A 33.4 % | B 100.0 %",
            "  CPU_1T: A 33.3 % | B under 0.1 %",
            "  GPU: A 33.3 % | B 0.0 %",
        ]
    );
}

#[test]
fn an_empty_side_is_not_comparable_and_rendering_escapes_names() {
    let a = walls("A\u{202e}", &[1.0, 2.0]);
    let b = side("B", Vec::new());
    let c = compare(&a, &b, "label x\n");
    assert!(!c.comparable());
    let text = c.render();
    assert!(
        !text.contains('\u{202e}') && text.contains("A\\u{202e}"),
        "{text}"
    );
    assert!(text.contains("No unit on B"));
}

/// A GAME (70 °C) or BUILD (88 °C) session `i` of `seconds` labelled seconds: every game and every build has the same
/// temperature on both sides, so no change has an effect.
fn session(i: i64, workload: Workload, seconds: u64) -> Unit {
    let start = Timestamp::from_secs(T + i * 86_400);
    Unit {
        start,
        end: Timestamp::from_micros(start.micros() + seconds as i64 * 1_000_000),
        workload: Some(workload),
        label: None,
        values: vec![(
            Metric::CpuTemp,
            if workload == Workload::Game {
                70.0
            } else {
                88.0
            },
        )],
        limiters: Vec::new(),
        seconds,
        coverage: Some(1.0),
        versions: vec![1],
    }
}

/// A side of `games` sessions of `game_s` seconds and `builds` of `build_s`, with the mix by time as `compare_cmd`
/// builds it (the units' labelled seconds per workload).
fn sessions(name: &str, (games, game_s): (i64, u64), (builds, build_s): (i64, u64)) -> Side {
    let mut units: Vec<Unit> = (0..games)
        .map(|i| session(i, Workload::Game, game_s))
        .collect();
    units.extend((0..builds).map(|i| session(games + i, Workload::Build, build_s)));
    let mut s = side(name, units);
    s.mix = vec![
        (Workload::Build, builds as u64 * build_s),
        (Workload::Game, games as u64 * game_s),
    ];
    s
}

/// N4-COL-02 (BC-2682): the means weigh units, so sides whose labelled time has the same mix but whose units do not
/// (2 games of 3 h and 10 builds of 3 min against 12 games of 30 min and the same builds: 92 % GAME by time on both,
/// 17 % against 55 % of the units) are not comparable: their Tctl means differ by the unit population alone.
#[test]
fn sides_with_the_same_time_mix_and_another_unit_mix_are_not_comparable() {
    let a = sessions("A", (2, 10_800), (10, 180));
    let b = sessions("B", (12, 1_800), (10, 180));
    let c = compare(&a, &b, "all sessions");
    assert!(!c.comparable(), "{}", c.render());
    let text = c.warnings.join("\n");
    assert!(
        text.contains(
            "Workload mix differs: Gaming 17 % of the compared units on A against 55 % on B, Compiling 83 % \
             against 45 %."
        ) && !text.contains("of the labelled time"),
        "{text}"
    );
}

/// LV-07 (BC-2882): the workloads whose share differs are worded in one warning, by the window's display names, the
/// sides named once (live audit of 0.1.798, frame `r4-cmp-01`: one "Workload mix differs: GAME is ..." per workload).
#[test]
fn a_mix_that_differs_in_several_workloads_is_one_warning_with_display_names() {
    let mut a = walls("A", &[10.0, 11.0]);
    let mut b = walls("B", &[10.0, 11.0]);
    a.mix = vec![
        (Workload::Game, 82),
        (Workload::Build, 8),
        (Workload::Other, 10),
    ];
    b.mix = vec![(Workload::Build, 69), (Workload::Other, 31)];
    let c = compare(&a, &b, "x");
    let mix: Vec<&String> = c
        .warnings
        .iter()
        .filter(|w| w.starts_with("Workload mix differs"))
        .collect();
    // Item 387 (BC-3119): a share below 10 % with one decimal, as the advice writes it.
    assert_eq!(
        mix,
        [
            "Workload mix differs: Gaming 82 % of the labelled time on A against 0 % on B, Compiling 8.0 % against \
             69 %, General use 10 % against 31 %."
        ]
    );
}

/// N4-COL-02: the mix by time is still checked (the more cautious of the review's options, B): the same units with
/// longer games on B (50 % against 80 % GAME by time) stay not comparable, by their time only.
#[test]
fn sides_with_the_same_unit_mix_and_another_time_mix_stay_not_comparable_by_their_time() {
    let a = sessions("A", (5, 1_800), (5, 1_800));
    let b = sessions("B", (5, 7_200), (5, 1_800));
    let c = compare(&a, &b, "all sessions");
    let text = c.warnings.join("\n");
    assert!(
        text.contains("Gaming 50 % of the labelled time on A against 80 % on B")
            && !text.contains("of the compared units"),
        "{text}"
    );
    // The same units in the same proportion and length: comparable.
    assert!(compare(&a, &a.clone(), "all sessions").comparable());
}
