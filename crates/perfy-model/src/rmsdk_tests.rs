//! Tests of the Ryzen Master record judgement (item 301): the records and values of the development PC's stored
//! data (2026-11-06 to 2026-11-10), the rule's edges, absurd values and the details.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::check;

/// A record of the given fields, the others absent.
fn record(pairs: &[(Field, f64)]) -> Values {
    let mut values = [None; COUNT];
    for (field, value) in pairs {
        values[field.index()] = Some(*value);
    }
    values
}

/// A record of a desktop CPU at work: every field filled with a value of its range (Tctl 47.875 °C, PPT 45.5 W of a
/// 200 W limit, TDC 160 A and EDC 225 A limits, cHTC 95 °C, the stock limits of sensors.md §3.4).
const DESKTOP: [(Field, f64); COUNT] = [
    (Field::Temperature, 47.875),
    (Field::PptValue, 45.5),
    (Field::PptLimit, 200.0),
    (Field::TdcValue, 31.2),
    (Field::TdcLimit, 160.0),
    (Field::EdcValue, 52.4),
    (Field::EdcLimit, 225.0),
    (Field::HtcLimit, 95.0),
    (Field::PeakCoreVoltage, 1.244),
    (Field::AvgCoreVoltage, 1.012),
    (Field::SocVoltage, 1.025),
    (Field::PeakSpeed, 5_512.0),
    (Field::VddPower, 33.1),
    (Field::SocPower, 9.8),
    (Field::FclkFreq, 2_100.0),
    (Field::CclkFmax, 5_750.0),
];

/// The desktop record with `changes` applied.
fn desktop_with(changes: &[(Field, f64)]) -> Values {
    let mut values = record(&DESKTOP);
    for (field, value) in changes {
        values[field.index()] = Some(*value);
    }
    values
}

/// The desktop record without `fields`.
fn desktop_without(fields: &[Field]) -> Values {
    let mut values = record(&DESKTOP);
    for field in fields {
        values[field.index()] = None;
    }
    values
}

/// The stored readings set to 0, as the records of 2026-11-08 to 2026-11-10 held them, beside `limits`.
fn zeros_beside(limits: &[(Field, f64)]) -> Values {
    let mut pairs: Vec<(Field, f64)> = FIELDS
        .into_iter()
        .filter(|f| f.kind() == Kind::Reading && f.metric().is_some())
        .map(|f| (f, 0.0))
        .collect();
    pairs.extend_from_slice(limits);
    record(&pairs)
}

#[test]
fn a_record_of_readings_is_kept_whole() {
    assert_eq!(judge(&record(&DESKTOP)), Verdict::Keep(Dropped::NONE));
    // Only the 10 fields the collector stores, as the store's repair judges them.
    let stored: Vec<(Field, f64)> = DESKTOP
        .into_iter()
        .filter(|(f, _)| f.metric().is_some())
        .collect();
    assert_eq!(judge(&record(&stored)), Verdict::Keep(Dropped::NONE));
}

/// Item 292: the stored records of 2026-11-08 to 2026-11-10 (every stored reading 0), alone, beside the impossible
/// limits some of them held and beside filled clock settings; and, judged by their zeros before their limits (item 292
/// follow-up review I-2), the record of #152 (2026-11-06: a PPT limit of 0.2 W, TDC and cHTC limits of 0 and every
/// value 0) and records of zeros with a PPT limit or two limits below 1.
#[test]
fn a_record_whose_every_reading_is_0_is_refused_whatever_its_limits_and_settings() {
    let cases = [
        zeros_beside(&[]),
        zeros_beside(&[(Field::TdcLimit, 3_910.9)]),
        zeros_beside(&[(Field::EdcLimit, 983_112_450.0)]),
        zeros_beside(&[(Field::PptLimit, 7.8e8), (Field::HtcLimit, 95.0)]),
        zeros_beside(&[(Field::FclkFreq, 2_100.0), (Field::CclkFmax, 5_750.0)]),
        zeros_beside(&[(Field::PptLimit, 200.0), (Field::HtcLimit, 0.0)]),
        record(&[(Field::Temperature, -0.0), (Field::VddPower, 0.0)]),
        zeros_beside(&[
            (Field::PptLimit, 0.2),
            (Field::TdcLimit, 0.0),
            (Field::HtcLimit, 0.0),
            (Field::EdcLimit, 193.3),
        ]),
        zeros_beside(&[(Field::PptLimit, 0.2)]),
        record(&[
            (Field::Temperature, 0.0),
            (Field::TdcLimit, 0.0),
            (Field::HtcLimit, 0.0),
        ]),
    ];
    for values in cases {
        assert_eq!(
            judge(&values),
            Verdict::Refuse(Refusal::Unfilled),
            "{values:?}"
        );
    }
}

/// #152: beside a reading that is not 0, or with no reading present, a PPT limit below 1 W or two limits below 1
/// refuse the record; the first such limit is named.
#[test]
fn a_low_ppt_limit_or_two_low_limits_refuse_the_record() {
    for (changes, named) in [
        (vec![(Field::PptLimit, 0.99)], (Field::PptLimit, 0.99)),
        (vec![(Field::PptLimit, 0.0)], (Field::PptLimit, 0.0)),
        (vec![(Field::PptLimit, -3.0e38)], (Field::PptLimit, -3.0e38)),
        (
            vec![(Field::TdcLimit, 0.0), (Field::HtcLimit, 0.0)],
            (Field::TdcLimit, 0.0),
        ),
        (
            vec![(Field::HtcLimit, 0.5), (Field::EdcLimit, 0.0)],
            (Field::EdcLimit, 0.0),
        ),
    ] {
        assert_eq!(
            judge(&desktop_with(&changes)),
            Verdict::Refuse(Refusal::LowLimit(named.0, named.1)),
            "{changes:?}"
        );
    }
    // The limits of the record of #152 beside a reading that is not 0, and without any reading.
    let limits = [
        (Field::PptLimit, 0.2),
        (Field::TdcLimit, 0.0),
        (Field::HtcLimit, 0.0),
        (Field::EdcLimit, 193.3),
    ];
    for values in [
        record(&[limits.as_slice(), &[(Field::Temperature, 47.875)]].concat()),
        record(&limits),
    ] {
        assert_eq!(
            judge(&values),
            Verdict::Refuse(Refusal::LowLimit(Field::PptLimit, 0.2)),
            "{values:?}"
        );
    }
}

/// #152 review M1: a CPU may report a limit it does not have as 0 rather than -1, so a single limit below 1 other than
/// the PPT limit is dropped and the rest kept, as the broker's helper has dropped it since #152 (item 301
/// integration: one rule for the helper and the repair).
#[test]
fn a_single_limit_below_1_other_than_the_ppt_limit_is_dropped() {
    for field in [Field::TdcLimit, Field::EdcLimit, Field::HtcLimit] {
        for low in [0.0, -0.0, 0.5, 0.999, -1.0e-3, -5.0, -3.0e38] {
            assert_eq!(
                judge(&desktop_with(&[(field, low)])),
                Verdict::Keep(Dropped::NONE.with(field)),
                "{field:?} {low}"
            );
        }
    }
}

/// Item 301: a limit above the ceiling of its unit is impossible, and refuses the record whose other values are
/// readings: the limits stored beside other values on 2026-11-06 (a TDC limit of 5.0e4 A, an EDC limit of 1.8e6 A),
/// beside the records of zeros of item 292 (an EDC limit of 9.8e8 A, a PPT limit of 7.8e8 W), the record that held
/// only a PPT limit of 7.8e8 W, and a cHTC limit of 250 °C.
#[test]
fn a_limit_above_the_ceiling_of_its_unit_refuses_the_record() {
    for (field, value) in [
        (Field::TdcLimit, 5.0e4),
        (Field::EdcLimit, 1.8e6),
        (Field::EdcLimit, 983_112_450.0),
        (Field::PptLimit, 7.8e8),
        (Field::HtcLimit, 250.0),
        (Field::PptLimit, MAX_LIMIT_W + 0.1),
        (Field::TdcLimit, MAX_LIMIT_A + 0.1),
        (Field::EdcLimit, f64::MAX),
        (Field::HtcLimit, MAX_LIMIT_C + 0.1),
    ] {
        assert_eq!(
            judge(&desktop_with(&[(field, value)])),
            Verdict::Refuse(Refusal::HighLimit(field, value)),
            "{field:?} {value}"
        );
    }
    assert_eq!(
        judge(&record(&[(Field::PptLimit, 7.8e8)])),
        Verdict::Refuse(Refusal::HighLimit(Field::PptLimit, 7.8e8))
    );
}

/// Every limit up to the ceiling of its unit is kept: a limit at its ceiling, the PPT limit of 1 000 W of PBO
/// "Motherboard", raised TDC and EDC limits of 540 A, a desktop CPU's stock limits and a handheld's PPT limit of a few
/// watts.
#[test]
fn limits_from_1_to_the_ceiling_of_their_unit_are_kept() {
    for (field, value) in [
        (Field::PptLimit, MAX_LIMIT_W),
        (Field::TdcLimit, MAX_LIMIT_A),
        (Field::EdcLimit, MAX_LIMIT_A),
        (Field::HtcLimit, MAX_LIMIT_C),
        (Field::PptLimit, 1_000.0),
        (Field::TdcLimit, 540.0),
        (Field::EdcLimit, 540.0),
        (Field::PptLimit, 6.0),
        (Field::PptLimit, MIN_LIMIT),
        (Field::HtcLimit, 95.0),
    ] {
        assert_eq!(
            judge(&desktop_with(&[(field, value)])),
            Verdict::Keep(Dropped::NONE),
            "{field:?} {value}"
        );
    }
}

/// Item 301 review F1: limits are settings, and a ceiling that refused a real setting would refuse every record of the
/// machine (limits rarely change). Every PPT, TDC and EDC limit up to ten times the highest setting found (PBO
/// "Motherboard", PPT 1 000 W) keeps the record: 1 000 W and A, 9 999 W and A, and a TDC limit of 3 910.9 A, which a
/// ceiling of 3 000 A refused.
#[test]
fn limits_up_to_ten_times_the_highest_setting_found_are_kept() {
    for limit in [1_000.0, 3_000.1, 3_910.9, 9_999.0, 10_000.0] {
        let values = desktop_with(&[
            (Field::PptLimit, limit),
            (Field::TdcLimit, limit),
            (Field::EdcLimit, limit),
        ]);
        assert_eq!(judge(&values), Verdict::Keep(Dropped::NONE), "{limit}");
    }
    assert_eq!(
        judge(&desktop_with(&[(Field::EdcLimit, 10_000.5)])),
        Verdict::Refuse(Refusal::HighLimit(Field::EdcLimit, 10_000.5))
    );
}

/// Item 301: a reading or a clock setting outside its physical range refuses the whole record, its other values
/// being as wrong (2026-11-06, while AMD Software held the SDK: SoC voltages of 0.05 V and 2.34 V, DEC-181).
#[test]
fn a_reading_or_setting_outside_its_range_refuses_the_record() {
    for (field, value) in [
        (Field::SocVoltage, 0.05),
        (Field::SocVoltage, 2.34),
        (Field::Temperature, -40.125),
        (Field::Temperature, 200.125),
        (Field::PptValue, -0.1),
        (Field::PptValue, 3_000.1),
        (Field::TdcValue, 3_910.9),
        (Field::EdcValue, -1.0),
        (Field::PeakCoreVoltage, 3.001),
        (Field::AvgCoreVoltage, -0.001),
        (Field::VddPower, 1.0e9),
        (Field::SocPower, -2.0),
        (Field::PeakSpeed, 15_000.5),
        (Field::FclkFreq, -100.0),
        (Field::CclkFmax, 1.0e12),
    ] {
        assert_eq!(
            judge(&desktop_with(&[(field, value)])),
            Verdict::Refuse(Refusal::OutOfRange(field, value)),
            "{field:?} {value}"
        );
    }
}

/// The edges of each range are values of a running CPU, kept as read (a sub-zero Tctl included, DEC-125).
#[test]
fn values_at_the_edges_of_their_ranges_are_kept() {
    for field in FIELDS {
        let (min, max) = field.range();
        for value in [min.max(MIN_LIMIT.min(max)), max, -0.125, 0.5, 1.0] {
            let in_range = min <= value && value <= max && value != 0.0;
            if !in_range || (field.kind() == Kind::Limit && value < MIN_LIMIT) {
                continue;
            }
            let values = desktop_with(&[(field, value)]);
            assert_eq!(
                judge(&values),
                Verdict::Keep(Dropped::NONE),
                "{field:?} {value}"
            );
        }
    }
    assert_eq!(
        judge(&desktop_with(&[(Field::Temperature, -12.5)])),
        Verdict::Keep(Dropped::NONE)
    );
}

/// Item 292: in a record of readings, a reading or clock setting of exactly 0 is a field the SDK did not fill: it is
/// dropped and the rest kept, a SoC voltage of 0 V (outside its range) included.
#[test]
fn each_reading_or_setting_of_exactly_0_is_dropped_and_the_rest_kept() {
    for field in FIELDS.into_iter().filter(|f| f.kind() != Kind::Limit) {
        for zero in [0.0, -0.0] {
            assert_eq!(
                judge(&desktop_with(&[(field, zero)])),
                Verdict::Keep(Dropped::NONE.with(field)),
                "{field:?}"
            );
        }
    }
    let several = desktop_with(&[
        (Field::SocVoltage, 0.0),
        (Field::FclkFreq, 0.0),
        (Field::Temperature, 0.0),
        (Field::HtcLimit, 0.0),
    ]);
    let Verdict::Keep(dropped) = judge(&several) else {
        panic!("kept");
    };
    assert_eq!(
        dropped.fields().collect::<Vec<_>>(),
        [
            Field::Temperature,
            Field::HtcLimit,
            Field::SocVoltage,
            Field::FclkFreq
        ]
    );
    // A zero is dropped, never a reason to refuse; a value out of range beside it still refuses.
    assert_eq!(
        judge(&desktop_with(&[
            (Field::Temperature, 0.0),
            (Field::SocVoltage, 2.34)
        ])),
        Verdict::Refuse(Refusal::OutOfRange(Field::SocVoltage, 2.34))
    );
}

#[test]
fn absent_fields_are_not_judged() {
    assert_eq!(judge(&[None; COUNT]), Verdict::Keep(Dropped::NONE));
    assert_eq!(
        judge(&record(&[
            (Field::PptLimit, 200.0),
            (Field::HtcLimit, 95.0)
        ])),
        Verdict::Keep(Dropped::NONE),
        "limits without readings"
    );
    assert_eq!(
        judge(&desktop_without(&[Field::Temperature, Field::SocVoltage])),
        Verdict::Keep(Dropped::NONE)
    );
    // A record without readings is not a record of zeros.
    assert_eq!(
        judge(&record(&[(Field::FclkFreq, 0.0), (Field::PptLimit, 200.0)])),
        Verdict::Keep(Dropped::NONE.with(Field::FclkFreq))
    );
}

#[test]
fn a_value_that_is_not_finite_refuses_the_record() {
    for field in FIELDS {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let verdict = judge(&desktop_with(&[(field, value)]));
            let Verdict::Refuse(refusal) = verdict else {
                panic!("{field:?} {value}: {verdict:?}");
            };
            assert_eq!(refusal.field(), Some(field), "{field:?} {value}");
        }
    }
}

/// The details fit the broker's status detail after `GetCPUParameters: ` and name the field and its value; a limit
/// above its ceiling says so (`too high`), so that it reads apart from a limit below 1 (#152). [`judge`] names a limit
/// in a low or high limit refusal only.
#[test]
fn the_details_are_short_printable_ascii_and_name_the_value() {
    assert_eq!(Refusal::Unfilled.detail(), "not readings (every reading 0)");
    assert_eq!(
        Refusal::LowLimit(Field::PptLimit, 0.2).detail(),
        "not readings (PPT limit 0.2 W)"
    );
    assert_eq!(
        Refusal::HighLimit(Field::EdcLimit, 983_112_450.0).detail(),
        "not readings (EDC limit 9.8e8 A too high)"
    );
    assert_eq!(
        Refusal::OutOfRange(Field::SocVoltage, 2.34).detail(),
        "not readings (SoC voltage 2.3 V)"
    );
    let values = [
        0.0,
        -0.0,
        0.2,
        9_999.9,
        1.0e4,
        -1.0e4,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for field in FIELDS {
        for value in values {
            let mut refusals = vec![Refusal::OutOfRange(field, value)];
            if field.kind() == Kind::Limit {
                refusals.extend([
                    Refusal::LowLimit(field, value),
                    Refusal::HighLimit(field, value),
                ]);
            }
            for refusal in refusals {
                let detail = refusal.detail();
                assert!(
                    detail.len() <= MAX_DETAIL,
                    "{detail} ({} bytes)",
                    detail.len()
                );
                assert!(
                    detail.bytes().all(|b| (b' '..=b'~').contains(&b)),
                    "{detail}"
                );
                assert!(
                    detail.starts_with(NOT_READINGS) && detail.ends_with(')'),
                    "{detail}"
                );
                assert!(detail.contains(field.name()), "{detail}");
            }
        }
    }
}

/// The ranges of the readings are the store's (DEC-125). The PPT, TDC and EDC ceilings lie above the store's bound
/// for the readings of their unit (a limit may be set above anything the CPU draws) and inside the store's range of
/// the limit, so a limit the judgement keeps is never flagged by the writer; the cHTC ceiling is the store's bound for
/// temperatures (item 292 review L3, item 301 review F1).
#[test]
fn the_ranges_are_the_catalogues_and_the_ceilings_lie_inside_the_stored_ranges() {
    let bound = |metric: &str| {
        let r = crate::metrics::plausible_range(metric).expect("catalogued");
        (r.min, r.max)
    };
    for field in FIELDS {
        if let Some(metric) = field.metric()
            && field.kind() == Kind::Reading
        {
            assert_eq!(field.range(), bound(metric), "{field:?}");
        }
    }
    for (ceiling, reading, limit) in [
        (MAX_LIMIT_W, "cpu.ppt", "cpu.ppt.limit"),
        (MAX_LIMIT_A, "cpu.tdc", "cpu.tdc.limit"),
        (MAX_LIMIT_A, "cpu.edc", "cpu.edc.limit"),
    ] {
        assert!(
            bound(reading).1 < ceiling && ceiling <= bound(limit).1,
            "{limit}"
        );
    }
    assert_eq!(MAX_LIMIT_C, bound("cpu.htc.limit").1);
    assert_eq!(MAX_LIMIT_C, bound("cpu.tctl").1);
    assert_eq!(Field::PeakSpeed.range(), (0.0, 15_000.0));
    assert_eq!(Field::SocVoltage.range(), (0.5, 2.0));
    for field in FIELDS {
        let (min, max) = field.range();
        assert!(min.is_finite() && max.is_finite() && min < max, "{field:?}");
    }
}

/// The fields follow the record order, and the stored ones are exactly the catalogue's `rmsdk` metrics.
#[test]
fn the_stored_fields_are_the_catalogues_rmsdk_metrics() {
    for (i, field) in FIELDS.into_iter().enumerate() {
        assert_eq!(field.index(), i);
        if let Some(metric) = field.metric() {
            assert_eq!(Field::from_metric(metric), Some(field));
            assert!(crate::metrics::spec(metric, "rmsdk").is_some(), "{metric}");
        }
    }
    let catalogued: Vec<&str> = crate::metrics::METRICS
        .iter()
        .filter(|m| m.source == "rmsdk")
        .map(|m| m.metric)
        .collect();
    let stored: Vec<&str> = FIELDS.into_iter().filter_map(Field::metric).collect();
    assert_eq!(catalogued, stored);
    assert_eq!(Field::from_metric("cpu.temp.ccd"), None);
}

/// Over random records, with absurd values among them and the edges of each field's range (the records the broker's
/// tripwire `perfy-broker` `broker::rmsdk_version_tests` draws too, `perfy_testkit::prop::values_in_ranges`): a kept
/// record keeps only values of their ranges (or a dropped 0, or a single dropped limit below 1 other than the PPT
/// limit), a refused record holds a value the rule refuses (a low or high limit refusal names a limit), and judging
/// again gives the same verdict.
#[test]
fn the_verdict_follows_the_rule_on_any_record() {
    let ranges = FIELDS.map(Field::range);
    check("rmsdk-verdict", 20_000, |rng, _| {
        let values = perfy_testkit::prop::values_in_ranges(rng, &ranges);
        let verdict = judge(&values);
        // Compared as text: a refusal of a NaN holds a NaN, which equals nothing.
        if format!("{:?}", judge(&values)) != format!("{verdict:?}") {
            return Err(format!("not deterministic: {values:?}"));
        }
        let present = |f: Field| values[f.index()];
        let ok = |f: Field, v: f64| {
            let (min, max) = f.range();
            v.is_finite() && min <= v && v <= max
        };
        match verdict {
            Verdict::Keep(dropped) => {
                for field in FIELDS {
                    let Some(v) = present(field) else {
                        if dropped.contains(field) {
                            return Err(format!("{field:?} absent and dropped"));
                        }
                        continue;
                    };
                    let kept_ok = if dropped.contains(field) {
                        match field.kind() {
                            Kind::Limit => v.is_finite() && v < MIN_LIMIT,
                            Kind::Reading | Kind::Setting => v == 0.0,
                        }
                    } else {
                        ok(field, v) && (field.kind() == Kind::Limit || v != 0.0)
                    };
                    if !kept_ok {
                        return Err(format!("{field:?} {v} kept: {values:?}"));
                    }
                }
                let limits_dropped = dropped.fields().filter(|f| f.kind() == Kind::Limit).count();
                if limits_dropped > 1 || dropped.contains(Field::PptLimit) {
                    return Err(format!("limits dropped {dropped:?}: {values:?}"));
                }
            }
            Verdict::Refuse(Refusal::Unfilled) => {
                let readings: Vec<f64> = FIELDS
                    .into_iter()
                    .filter(|f| f.kind() == Kind::Reading)
                    .filter_map(present)
                    .collect();
                if readings.is_empty() || readings.iter().any(|v| *v != 0.0) {
                    return Err(format!("unfilled: {values:?}"));
                }
            }
            Verdict::Refuse(refusal) => {
                let Some(field) = refusal.field() else {
                    return Err(format!("{refusal:?}"));
                };
                let Some(v) = present(field) else {
                    return Err(format!("{refusal:?} names an absent field"));
                };
                if matches!(refusal, Refusal::LowLimit(..) | Refusal::HighLimit(..))
                    && field.kind() != Kind::Limit
                {
                    return Err(format!("{refusal:?} names a field that is not a limit"));
                }
                let low_limit = field.kind() == Kind::Limit && v < MIN_LIMIT;
                if ok(field, v) && !low_limit {
                    return Err(format!("{refusal:?} names a value of its range"));
                }
            }
        }
        Ok(())
    });
}
