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
