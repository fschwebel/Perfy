//! Tests of the Ryzen Master record judgement (item 301): the records and values of the development PC's stored
//! data (2026-11-06 to 2026-11-10), the rule's edges, absurd values and the details.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::check;

/// The judgement of a machine that has reported no field: that of version 3 (a reading of 0 dropped). The tests of
/// item 304 call [`super::judge`] with the set they need.
fn judge(values: &Values) -> Verdict {
    super::judge(values, Reported::NONE)
}

/// The six readings the store keeps, every one reported: the development PC's set (its stored records hold each of
/// them with values other than 0).
fn every_stored_reading() -> Reported {
    FIELDS.into_iter().fold(Reported::NONE, Reported::with)
}

/// A random set of reported fields.
fn some_reported(rng: &mut perfy_testkit::Rng) -> Reported {
    FIELDS
        .into_iter()
        .filter(|_| rng.below(2) == 1)
        .fold(Reported::NONE, Reported::with)
}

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
/// refuse the record; the first such limit is named. Below 1 as stored: 0.94 W and 0.95 W are stored as 0.9 W (0.95 /
/// 0.1 is 9.4999... in binary floating point), while a limit above 0.95 W is stored as 1.0 W (the 0.1 resolution of the
/// limits, integration security review I1).
#[test]
fn a_low_ppt_limit_or_two_low_limits_refuse_the_record() {
    for (changes, named) in [
        (vec![(Field::PptLimit, 0.94)], (Field::PptLimit, 0.94)),
        (vec![(Field::PptLimit, 0.95)], (Field::PptLimit, 0.95)),
        (
            vec![(Field::PptLimit, f64::from(0.95_f32))],
            (Field::PptLimit, f64::from(0.95_f32)),
        ),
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
    // Above 0.95 W, the next f64 and the SDK's next f32 (0.95000005 W): stored as 1.0 W, kept.
    for above in [0.95_f64.next_up(), f64::from(0.95_f32.next_up())] {
        assert_eq!(
            judge(&desktop_with(&[(Field::PptLimit, above)])),
            Verdict::Keep(Dropped::NONE),
            "{above}"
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

/// #152 review M1: a CPU may report a limit it does not have as 0 rather than -1, so a single limit from 0 to below 1
/// other than the PPT limit is dropped and the rest kept, as the broker's helper has dropped it since #152 (item 301
/// integration: one rule for the helper and the repair). A limit of -0.001 is stored as 0.
#[test]
fn a_single_limit_from_0_to_below_1_other_than_the_ppt_limit_is_dropped() {
    for field in [Field::TdcLimit, Field::EdcLimit, Field::HtcLimit] {
        for low in [0.0, -0.0, 0.5, 0.94, -1.0e-3] {
            assert_eq!(
                judge(&desktop_with(&[(field, low)])),
                Verdict::Keep(Dropped::NONE.with(field)),
                "{field:?} {low}"
            );
        }
    }
}

/// Item 305 (DEC-221): a single limit below 0 other than the PPT limit is impossible (no limit setting is negative; a
/// CPU reports a limit it does not have as 0, or as the SDK's -1, which the shim's record leaves out) and refuses the
/// record, where version 3 dropped it. Its detail says `below 0`. Checked after version 3's checks: two limits below 1
/// stay a failed read (#152), a record of zeros stays one, and a value out of range beside it gives its refusal.
#[test]
fn a_single_limit_below_0_other_than_the_ppt_limit_refuses_the_record() {
    for field in [Field::TdcLimit, Field::EdcLimit, Field::HtcLimit] {
        // -0.06 is stored as -0.1 (a step of 0.1).
        for low in [-0.06, -0.5, -1.0, -5.0, -3.0e38, f64::MIN] {
            for reported in [Reported::NONE, every_stored_reading()] {
                assert_eq!(
                    super::judge(&desktop_with(&[(field, low)]), reported),
                    Verdict::Refuse(Refusal::NegativeLimit(field, low)),
                    "{field:?} {low}"
                );
            }
        }
    }
    assert_eq!(
        judge(&desktop_with(&[
            (Field::TdcLimit, -2.0),
            (Field::HtcLimit, 0.0)
        ])),
        Verdict::Refuse(Refusal::LowLimit(Field::TdcLimit, -2.0))
    );
    assert_eq!(
        judge(&zeros_beside(&[(Field::TdcLimit, -2.0)])),
        Verdict::Refuse(Refusal::Unfilled)
    );
    assert_eq!(
        judge(&desktop_with(&[
            (Field::TdcLimit, -2.0),
            (Field::SocVoltage, 2.34)
        ])),
        Verdict::Refuse(Refusal::OutOfRange(Field::SocVoltage, 2.34))
    );
    assert_eq!(
        Refusal::NegativeLimit(Field::TdcLimit, -2.0).detail(),
        "not readings (TDC limit -2.0 A below 0)"
    );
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

/// Item 301: a stored reading outside its physical range refuses the whole record, its other values being as wrong
/// (2026-11-06, while AMD Software held the SDK: SoC voltages of 0.05 V and 2.34 V, DEC-181). The refusal names the
/// value as read.
#[test]
fn a_stored_reading_outside_its_range_refuses_the_record() {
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
    ] {
        assert_eq!(
            judge(&desktop_with(&[(field, value)])),
            Verdict::Refuse(Refusal::OutOfRange(field, value)),
            "{field:?} {value}"
        );
    }
}

/// Integration security review M1: a value outside its range in one of the six fields the store does not hold is
/// dropped, as if absent, and the record kept: no stored value depends on these fields, and their ranges rest on 40
/// samples of one PC, so a range that a CPU's normal value left would refuse every record of that CPU. Absent, it is
/// no reading either: beside stored readings of 0 the record is one of zeros. Before, each such record was refused, and
/// the broker's helper ended every 30 minutes for its restart to initialise the SDK again.
#[test]
fn a_value_outside_its_range_in_a_field_the_store_does_not_hold_is_dropped() {
    let unheld: Vec<Field> = FIELDS
        .into_iter()
        .filter(|f| f.metric().is_none())
        .collect();
    assert_eq!(
        unheld,
        [
            Field::AvgCoreVoltage,
            Field::PeakSpeed,
            Field::VddPower,
            Field::SocPower,
            Field::FclkFreq,
            Field::CclkFmax
        ]
    );
    for field in unheld {
        let (min, max) = field.range();
        for value in [
            min - 0.001,
            -100.0,
            max + 0.5,
            1.0e12,
            f64::MAX,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(
                judge(&desktop_with(&[(field, value)])),
                Verdict::Keep(Dropped::NONE.with(field)),
                "{field:?} {value}"
            );
            assert_eq!(
                judge(&zeros_beside(&[(field, value)])),
                Verdict::Refuse(Refusal::Unfilled),
                "{field:?} {value} beside stored readings of 0"
            );
        }
    }
}

/// Integration security review I1: each stored field is judged as the store keeps it, rounded to the resolution of its
/// series. A Tctl of 0.05 °C or -0.06 °C (a step of 0.125 °C) is stored as 0 °C: dropped beside other readings;
/// with every stored reading below half its step, the record is one of zeros; a SoC voltage of 0.4996 V is stored as
/// 0.500 V, inside its range, and one of 0.4994 V as 0.499 V, outside it; a PPT limit of 0.96 W is stored as 1.0 W.
/// A refusal names the value as read, and a field the store does not hold is judged as read. Before, a Tctl of
/// 0.05 °C passed as a reading and was stored as 0 °C.
#[test]
fn each_stored_value_is_judged_as_the_store_keeps_it() {
    assert_eq!(Field::Temperature.as_stored(0.05), 0.0);
    for tiny in [0.05, -0.06] {
        assert_eq!(
            judge(&desktop_with(&[(Field::Temperature, tiny)])),
            Verdict::Keep(Dropped::NONE.with(Field::Temperature)),
            "{tiny}"
        );
    }
    assert_eq!(
        judge(&desktop_with(&[(Field::Temperature, 0.07)])),
        Verdict::Keep(Dropped::NONE),
        "stored as 0.125 °C"
    );
    let below_half_a_step: Vec<(Field, f64)> = FIELDS
        .into_iter()
        .filter(|f| f.kind() == Kind::Reading && f.metric().is_some())
        .map(|f| (f, 4.0e-5))
        .collect();
    assert_eq!(
        judge(&record(&below_half_a_step)),
        Verdict::Refuse(Refusal::Unfilled)
    );
    assert_eq!(
        judge(&desktop_with(&[(Field::SocVoltage, 0.4996)])),
        Verdict::Keep(Dropped::NONE)
    );
    assert_eq!(
        judge(&desktop_with(&[(Field::SocVoltage, 0.4994)])),
        Verdict::Refuse(Refusal::OutOfRange(Field::SocVoltage, 0.4994))
    );
    assert_eq!(
        judge(&desktop_with(&[(Field::PptLimit, 0.96)])),
        Verdict::Keep(Dropped::NONE)
    );
    assert_eq!(Field::PeakSpeed.as_stored(0.04), 0.04);
    assert_eq!(
        judge(&desktop_with(&[(Field::PeakSpeed, 0.04)])),
        Verdict::Keep(Dropped::NONE)
    );
    // Stored values are kept as they are: judging a stored record again gives the same verdict.
    for field in FIELDS.into_iter().filter(|f| f.metric().is_some()) {
        for value in [0.4996, 47.875, 3_000.1, 7.8e8, -40.06] {
            let stored = field.as_stored(value);
            assert_eq!(field.as_stored(stored), stored, "{field:?} {value}");
        }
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

/// A value that is not finite refuses the record, unless the store does not hold its field (integration security
/// review M1: dropped).
#[test]
fn a_value_that_is_not_finite_refuses_the_record_if_the_store_holds_its_field() {
    for field in FIELDS {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let verdict = judge(&desktop_with(&[(field, value)]));
            if field.metric().is_none() {
                assert_eq!(
                    verdict,
                    Verdict::Keep(Dropped::NONE.with(field)),
                    "{field:?} {value}"
                );
                continue;
            }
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
            let mut refusals = vec![Refusal::OutOfRange(field, value), Refusal::Zero(field)];
            if field.kind() == Kind::Limit {
                refusals.extend([
                    Refusal::LowLimit(field, value),
                    Refusal::HighLimit(field, value),
                    Refusal::NegativeLimit(field, value),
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
/// record keeps only values whose stored value lies in their range (or a dropped 0, a single dropped limit below 1
/// other than the PPT limit, or a dropped value outside its range of a field the store does not hold), a refused
/// record holds a value the rule refuses (a low or high limit refusal names a limit, and no refusal names a field the
/// store does not hold), and judging again gives the same verdict.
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
        let stored = |f: Field, v: f64| f.as_stored(v);
        let ok = |f: Field, v: f64| f.holds(stored(f, v));
        // Integration security review M1: dropped as absent.
        let unheld = |f: Field, v: f64| f.metric().is_none() && v != 0.0 && !f.holds(v);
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
                        unheld(field, v)
                            || match field.kind() {
                                // Item 305: a dropped limit lies from 0 to below MIN_LIMIT.
                                Kind::Limit => (0.0..MIN_LIMIT).contains(&stored(field, v)),
                                Kind::Reading | Kind::Setting => stored(field, v) == 0.0,
                            }
                    } else {
                        ok(field, v) && (field.kind() == Kind::Limit || stored(field, v) != 0.0)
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
                    .filter_map(|f| present(f).filter(|v| !unheld(f, *v)).map(|v| stored(f, v)))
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
                if matches!(
                    refusal,
                    Refusal::LowLimit(..) | Refusal::HighLimit(..) | Refusal::NegativeLimit(..)
                ) && field.kind() != Kind::Limit
                {
                    return Err(format!("{refusal:?} names a field that is not a limit"));
                }
                if matches!(refusal, Refusal::NegativeLimit(..))
                    && (field == Field::PptLimit || stored(field, v) >= 0.0)
                {
                    return Err(format!("{refusal:?}: {values:?}"));
                }
                if field.metric().is_none() {
                    return Err(format!("{refusal:?} names a field the store does not hold"));
                }
                let low_limit = field.kind() == Kind::Limit && stored(field, v) < MIN_LIMIT;
                if ok(field, v) && !low_limit {
                    return Err(format!("{refusal:?} names a value of its range"));
                }
            }
        }
        Ok(())
    });
}

/// Item 304 (DEC-220): in a field the machine reports, a stored reading of exactly 0 refuses the record whole, its
/// first such field named; in a field it has not reported, the 0 is dropped as before. Each of the six stored
/// readings, read as 0, -0 and a value stored as 0 (a Tctl of 0.05 °C, a current or power of 0.04, a voltage of
/// 0.0004 V).
#[test]
fn a_stored_reading_of_0_in_a_field_the_machine_reports_refuses_the_record() {
    let readings: Vec<Field> = FIELDS
        .into_iter()
        .filter(|f| Reported::can_hold(*f))
        .collect();
    assert_eq!(
        readings,
        [
            Field::Temperature,
            Field::PptValue,
            Field::TdcValue,
            Field::EdcValue,
            Field::PeakCoreVoltage,
            Field::SocVoltage
        ]
    );
    for field in readings {
        let tiny = match field {
            Field::Temperature => 0.05,
            Field::PeakCoreVoltage | Field::SocVoltage => 4.0e-4,
            _ => 0.04,
        };
        for zero in [0.0, -0.0, tiny] {
            let values = desktop_with(&[(field, zero)]);
            assert_eq!(
                super::judge(&values, Reported::NONE.with(field)),
                Verdict::Refuse(Refusal::Zero(field)),
                "{field:?} {zero}"
            );
            assert_eq!(
                super::judge(&values, every_stored_reading()),
                Verdict::Refuse(Refusal::Zero(field)),
                "{field:?} {zero}"
            );
            let others = every_stored_reading()
                .fields()
                .filter(|f| *f != field)
                .fold(Reported::NONE, Reported::with);
            assert_eq!(
                super::judge(&values, others),
                Verdict::Keep(Dropped::NONE.with(field)),
                "{field:?} {zero}: never reported, dropped"
            );
        }
    }
}

/// Item 304: the false negatives of 2026-11-06 (sensors.md §3.4): 1 680 stored records of a PPT of 4.4 W beside a
/// Tctl and core and SoC voltages of 0, which the judgement of version 3 kept (the zeros dropped). On the development
/// PC, which reports the six stored readings, the record is refused for its Tctl of 0.
#[test]
fn the_records_of_a_ppt_beside_zeros_of_2026_11_06_are_refused() {
    let record = record(&[
        (Field::Temperature, 0.0),
        (Field::PptValue, 4.4),
        (Field::PeakCoreVoltage, 0.0),
        (Field::SocVoltage, 0.0),
    ]);
    assert_eq!(
        judge(&record),
        Verdict::Keep(
            Dropped::NONE
                .with(Field::Temperature)
                .with(Field::PeakCoreVoltage)
                .with(Field::SocVoltage)
        ),
        "version 3 kept it"
    );
    assert_eq!(
        super::judge(&record, every_stored_reading()),
        Verdict::Refuse(Refusal::Zero(Field::Temperature))
    );
    assert_eq!(
        Refusal::Zero(Field::Temperature).detail(),
        "not readings (Tctl 0 C)"
    );
}

/// Item 304: every record of zeros stays a record of zeros ([`Refusal::Unfilled`], skipped alike by the helper)
/// whatever the machine reports, and a clock setting or a reading the store does not keep, read as 0, is dropped
/// whatever it reports (no such field can be reported).
#[test]
fn records_of_zeros_stay_unfilled_and_unkept_fields_of_0_stay_dropped() {
    for values in [
        zeros_beside(&[]),
        zeros_beside(&[(Field::TdcLimit, 3_910.9)]),
        zeros_beside(&[(Field::PptLimit, 0.2)]),
        record(&[(Field::Temperature, 0.0)]),
    ] {
        assert_eq!(
            super::judge(&values, every_stored_reading()),
            Verdict::Refuse(Refusal::Unfilled),
            "{values:?}"
        );
    }
    let all = FIELDS.into_iter().fold(Reported::NONE, Reported::with);
    assert_eq!(all, every_stored_reading(), "only the stored readings");
    for field in FIELDS.into_iter().filter(|f| !Reported::can_hold(*f)) {
        if field.kind() == Kind::Limit {
            continue;
        }
        assert_eq!(
            super::judge(&desktop_with(&[(field, 0.0)]), all),
            Verdict::Keep(Dropped::NONE.with(field)),
            "{field:?}"
        );
    }
}

/// Item 304: a record of readings reports each stored reading it keeps with a stored value other than 0; a dropped
/// value, a value stored as 0, a limit, a clock setting, a field the store does not keep and every value of a refused
/// record report nothing.
#[test]
fn a_record_of_readings_reports_its_stored_readings_other_than_0() {
    let desktop = record(&DESKTOP);
    let verdict = judge(&desktop);
    assert_eq!(
        Reported::NONE.with_record(&desktop, &verdict),
        every_stored_reading()
    );
    let partial = desktop_with(&[(Field::Temperature, 0.05), (Field::SocVoltage, 0.0)]);
    let verdict = judge(&partial);
    assert_eq!(
        Reported::NONE
            .with_record(&partial, &verdict)
            .fields()
            .collect::<Vec<_>>(),
        [
            Field::PptValue,
            Field::TdcValue,
            Field::EdcValue,
            Field::PeakCoreVoltage
        ]
    );
    let garbage = desktop_with(&[(Field::SocVoltage, 2.34)]);
    let verdict = judge(&garbage);
    assert!(verdict.is_refused());
    assert_eq!(
        Reported::NONE.with_record(&garbage, &verdict),
        Reported::NONE
    );
    // Reported fields stay reported.
    let tctl = Reported::NONE.with(Field::Temperature);
    assert_eq!(tctl.with_record(&garbage, &verdict), tctl);
}

/// Item 304: the broker passes the set to a helper start as a number; only the six stored readings make one.
#[test]
fn the_bits_of_a_reported_set_name_stored_readings_only() {
    let all = every_stored_reading();
    assert_eq!(Reported::from_bits(all.bits()), Some(all));
    assert_eq!(Reported::from_bits(0), Some(Reported::NONE));
    for field in FIELDS {
        let bit = Dropped::bit(field);
        assert_eq!(
            Reported::from_bits(bit).is_some(),
            Reported::can_hold(field),
            "{field:?}"
        );
    }
    assert_eq!(Reported::from_bits(u16::MAX), None);
}

/// Item 304: the judgement of version 4 refuses more than that of version 3, never otherwise: over random records and
/// random reported sets, a record refused with fewer fields reported (none: version 3) is refused for the same reason
/// with more (a refusal for a 0 may then name an earlier field), a record kept with more fields reported is kept
/// alike with fewer, and each refusal for a 0 names a reported field whose stored value is 0.
#[test]
fn reporting_more_fields_only_refuses_more_records() {
    let ranges = FIELDS.map(Field::range);
    check("rmsdk-reported-monotonic", 20_000, |rng, _| {
        let values = perfy_testkit::prop::values_in_ranges(rng, &ranges);
        let fewer = some_reported(rng);
        let more = fewer.union(some_reported(rng));
        // Compared as text: a refusal of a NaN holds a NaN, which equals nothing.
        let text = |v: Verdict| format!("{v:?}");
        let (none, small, large) = (
            super::judge(&values, Reported::NONE),
            super::judge(&values, fewer),
            super::judge(&values, more),
        );
        for (a, b) in [(none, small), (small, large), (none, large)] {
            let same = match (a, b) {
                (Verdict::Refuse(Refusal::Zero(_)), Verdict::Refuse(Refusal::Zero(_))) => true,
                (Verdict::Refuse(_), _) => text(a) == text(b),
                (Verdict::Keep(_), Verdict::Keep(_)) => a == b,
                (Verdict::Keep(_), Verdict::Refuse(r)) => matches!(r, Refusal::Zero(_)),
            };
            if !same {
                return Err(format!("{a:?} then {b:?}: {values:?}"));
            }
        }
        if let Verdict::Refuse(Refusal::Zero(field)) = large {
            let stored = values[field.index()].map(|v| field.as_stored(v));
            if !more.contains(field) || stored != Some(0.0) {
                return Err(format!("{large:?} with {more:?}: {values:?}"));
            }
        }
        Ok(())
    });
}

/// Item 304 (DEC-220): the broker and the store's repair agree. What the broker keeps of a record (the stored fields
/// it does not drop, each as the store keeps it) is kept whole by the repair whatever the store's samples report, so
/// the repair never refuses a record the broker stored; and the fields the broker learns from that record are those
/// whose stored samples are other than 0, the repair's own rule for a reported field.
#[test]
fn the_broker_and_the_repair_agree_on_any_record() {
    let ranges = FIELDS.map(Field::range);
    check("rmsdk-broker-repair", 20_000, |rng, _| {
        let values = perfy_testkit::prop::values_in_ranges(rng, &ranges);
        let broker = some_reported(rng);
        let verdict = super::judge(&values, broker);
        let Verdict::Keep(dropped) = verdict else {
            return Ok(());
        };
        let mut stored = [None; COUNT];
        for field in FIELDS.into_iter().filter(|f| f.metric().is_some()) {
            if !dropped.contains(field) {
                stored[field.index()] = values[field.index()].map(|v| field.as_stored(v));
            }
        }
        for repair in [
            Reported::NONE,
            broker,
            every_stored_reading(),
            some_reported(rng),
        ] {
            let again = super::judge(&stored, repair);
            if again != Verdict::Keep(Dropped::NONE) {
                return Err(format!(
                    "the broker kept {values:?} with {broker:?}; the repair, with {repair:?}, gives {again:?}"
                ));
            }
        }
        let learned = Reported::NONE.with_record(&values, &verdict);
        let in_store = FIELDS
            .into_iter()
            .filter(|f| stored[f.index()].is_some_and(|v| v != 0.0))
            .fold(Reported::NONE, Reported::with);
        if learned != in_store {
            return Err(format!(
                "learned {learned:?}, stored {in_store:?}: {values:?}"
            ));
        }
        Ok(())
    });
}

/// A record of readings judged with `reported`, at `at` seconds.
fn learn(learner: &mut Learner, values: &Values, at: u64) -> (Verdict, Option<Field>) {
    let verdict = super::judge(values, learner.reported());
    let unlearned = learner.observe(values, &verdict, std::time::Duration::from_secs(at));
    (verdict, unlearned)
}

/// Item 304 follow-up review L2: a field is reported once REPORT_RECORDS records of readings, REPORT_SPAN apart from
/// the first to the last, gave it a value other than 0, counting only the records with at least REPORT_READINGS stored
/// readings other than 0: one record, many records within less than the span, or many records of a PPT alone (4 413
/// of them over 74 minutes on 2026-11-10) leave it unreported. An un-learned field is never learned again.
#[test]
fn a_field_is_reported_after_enough_records_of_readings_over_a_span() {
    let desktop = record(&DESKTOP);
    let mut learner = Learner::new(Evidence::PRODUCTION, Reported::NONE, Reported::NONE);
    learn(&mut learner, &desktop, 0);
    assert_eq!(learner.reported(), Reported::NONE, "one record");
    // Many records within less than the span.
    let mut learner = Learner::new(Evidence::PRODUCTION, Reported::NONE, Reported::NONE);
    for at in 0..2_000 {
        learn(&mut learner, &desktop, at / 4);
    }
    assert_eq!(learner.reported(), Reported::NONE, "2 000 records in 500 s");
    learn(&mut learner, &desktop, 600);
    assert_eq!(
        learner.reported(),
        every_stored_reading(),
        "and one 600 s after the first"
    );
    // Records of a PPT alone, or of two readings.
    let mut learner = Learner::new(Evidence::PRODUCTION, Reported::NONE, Reported::NONE);
    for at in 0..4_413 {
        learn(&mut learner, &record(&[(Field::PptValue, 8.0)]), at);
        learn(
            &mut learner,
            &record(&[(Field::PptValue, 141.0), (Field::TdcValue, 458.0)]),
            at,
        );
    }
    assert_eq!(
        learner.reported(),
        Reported::NONE,
        "records of fewer than three readings"
    );
    // At the thresholds exactly, and never an un-learned field.
    let soc = Reported::NONE.with(Field::SocVoltage);
    let mut learner = Learner::new(Evidence::PRODUCTION, Reported::NONE, soc);
    for at in 0..=u64::from(REPORT_RECORDS) {
        learn(&mut learner, &desktop, at);
    }
    assert_eq!(learner.reported(), every_stored_reading().minus(soc));
    assert_eq!(learner.unlearned(), soc);
    // A learner started with fields reported refuses their zeros at once.
    let mut learner = Learner::new(Evidence::PRODUCTION, every_stored_reading(), Reported::NONE);
    let (verdict, _) = learn(&mut learner, &desktop_with(&[(Field::Temperature, 0.0)]), 0);
    assert_eq!(verdict, Verdict::Refuse(Refusal::Zero(Field::Temperature)));
}

/// Item 304 follow-up review L3: UNLEARN_RUNS runs of refusals for a field's 0, each right after a record of readings,
/// within UNLEARN_WINDOW and with more records of readings than such refusals since the first of them, un-learn the
/// field: the learner says so once, its zeros are dropped from then on, and it is not learned again. A run of refused
/// records, however long, counts once; runs spread over more than the window, or with as many refusals as readings,
/// do not un-learn. Forgetting a field (the hold of follow-up review L1) leaves the others reported.
#[test]
fn a_field_whose_zeros_come_and_go_among_readings_is_un_learned() {
    let desktop = record(&DESKTOP);
    let tctl_0 = desktop_with(&[(Field::Temperature, 0.0)]);
    let reported = || Learner::new(Evidence::PRODUCTION, every_stored_reading(), Reported::NONE);
    // Two readings, then a 0: the tenth run un-learns Tctl.
    let mut learner = reported();
    let mut at = 0;
    let mut unlearned = Vec::new();
    for _ in 0..UNLEARN_RUNS {
        for values in [&desktop, &desktop, &tctl_0] {
            at += 1;
            unlearned.extend(learn(&mut learner, values, at).1);
        }
    }
    assert_eq!(unlearned, [Field::Temperature]);
    assert_eq!(
        learner.reported(),
        every_stored_reading().without(Field::Temperature)
    );
    assert_eq!(learner.unlearned(), Reported::NONE.with(Field::Temperature));
    let (verdict, again) = learn(&mut learner, &tctl_0, at + 1);
    assert_eq!(
        verdict,
        Verdict::Keep(Dropped::NONE.with(Field::Temperature))
    );
    assert_eq!(again, None);
    for later in 0..2_000 {
        learn(&mut learner, &desktop, at + 2 + later);
    }
    assert!(
        !learner.reported().contains(Field::Temperature),
        "never learned again"
    );
    // One long run of refusals (an SDK failure) counts once.
    let mut learner = reported();
    learn(&mut learner, &desktop, 0);
    for t in 1..5_000 {
        assert_eq!(learn(&mut learner, &tctl_0, t).1, None);
    }
    // Runs as many as readings, or spread over more than the window.
    for (readings, step) in [(1, 1), (2, UNLEARN_WINDOW.as_secs() / 5)] {
        let mut learner = reported();
        let mut at = 0;
        for _ in 0..2 * UNLEARN_RUNS {
            for _ in 0..readings {
                at += step;
                learn(&mut learner, &desktop, at);
            }
            at += step;
            assert_eq!(
                learn(&mut learner, &tctl_0, at).1,
                None,
                "{readings} {step}"
            );
        }
    }
    // Forgetting one field.
    let mut learner = reported();
    learner.forget(Field::SocVoltage);
    assert_eq!(
        learner.reported(),
        every_stored_reading().without(Field::SocVoltage)
    );
    assert_eq!(learner.unlearned(), Reported::NONE);
}

/// Item 304 re-review N3 (the fake clock: the learner's times): an un-learning expires after UNLEARN_EXPIRY, and the field
/// is then learned again from fresh evidence; at most UNLEARN_CAP un-learnings happen within it, so a third field that
/// meets the rule within the day stays reported and its zeros refused; the un-learnings a learner starts with count from
/// its origin. Before, an un-learning lasted for the rest of the process, and every field could be un-learned in turn.
#[test]
fn an_un_learning_expires_after_a_day_and_at_most_two_happen_in_one() {
    let t = std::time::Duration::from_secs;
    let desktop = record(&DESKTOP);
    let mut learner = Learner::new(Evidence::PRODUCTION, every_stored_reading(), Reported::NONE);
    assert!(learner.unlearn(Field::Temperature, t(0)));
    assert!(learner.unlearn(Field::PeakCoreVoltage, t(100)));
    assert!(
        !learner.unlearn(Field::SocVoltage, t(200)),
        "a third within the day"
    );
    assert!(
        !learner.unlearn(Field::TdcLimit, t(200)),
        "no limit is un-learned"
    );
    assert!(learner.reported().contains(Field::SocVoltage));
    learner.expire(t(86_399));
    assert!(
        learner.unlearned().contains(Field::Temperature),
        "still within the day"
    );
    learner.expire(t(86_400));
    assert_eq!(
        learner.unlearned(),
        Reported::NONE.with(Field::PeakCoreVoltage)
    );
    assert!(
        !learner.reported().contains(Field::Temperature),
        "learned again only from evidence"
    );
    assert!(
        learner.unlearn(Field::SocVoltage, t(86_400)),
        "one of the day's two left"
    );
    for s in 0..=u64::from(REPORT_RECORDS) {
        learn(&mut learner, &desktop, 86_400 + s);
    }
    assert!(
        learner.reported().contains(Field::Temperature),
        "learned again"
    );
    // Started with two un-learned fields: the cap is used until a day after the origin.
    let two = Reported::NONE
        .with(Field::Temperature)
        .with(Field::EdcValue);
    let mut learner = Learner::new(Evidence::PRODUCTION, every_stored_reading(), two);
    assert!(!learner.unlearn(Field::SocVoltage, t(1)));
    learner.expire(t(86_400));
    assert_eq!(learner.unlearned(), Reported::NONE);
    assert!(learner.unlearn(Field::SocVoltage, t(86_400)));
}

/// Item 304 re-review N3: a SDK that flickers field after field (Tctl, then the core voltage, then the SoC voltage, each
/// with its zeros among readings) un-learns two of them within the day; the third keeps refusing its zeros.
#[test]
fn a_flickering_sdk_un_learns_at_most_two_fields_a_day() {
    let desktop = record(&DESKTOP);
    let mut learner = Learner::new(Evidence::PRODUCTION, every_stored_reading(), Reported::NONE);
    let mut at = 0;
    let mut unlearned = Vec::new();
    for field in [
        Field::Temperature,
        Field::PeakCoreVoltage,
        Field::SocVoltage,
    ] {
        let zero = desktop_with(&[(field, 0.0)]);
        for _ in 0..UNLEARN_RUNS {
            for values in [&desktop, &desktop, &zero] {
                at += 1;
                unlearned.extend(learn(&mut learner, values, at).1);
            }
        }
    }
    assert_eq!(unlearned, [Field::Temperature, Field::PeakCoreVoltage]);
    let (verdict, _) = learn(
        &mut learner,
        &desktop_with(&[(Field::SocVoltage, 0.0)]),
        at + 1,
    );
    assert_eq!(verdict, Verdict::Refuse(Refusal::Zero(Field::SocVoltage)));
}
