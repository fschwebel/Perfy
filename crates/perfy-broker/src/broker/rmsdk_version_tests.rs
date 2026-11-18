//! Item 301 (review F3, follow-up review I1): the broker's helper and the store's one-time repair judge the Ryzen
//! Master records with one function, `perfy_model::rmsdk::judge`: the helper through [`judge`], the repair in
//! `perfy-store` `rmsdk_repair`. So they agree on every record. The repair judges the records stored before the first
//! start of a build that has it (its cover) and the broker the later ones, so a change of what the broker refuses or
//! drops raises `perfy_model::rmsdk::VERSION`: the repair then runs again, with a cover of its own, over the records
//! the broker stored before the change (storage.md §10). The version is pinned here to the one at which the broker's
//! verdicts last changed, so that such a change cannot pass without its review.

use super::rmsdk_helper::judge;
use perfy_model::rmsdk::{self, FIELDS, Field, Reported, Values, Verdict};
use perfy_testkit::check;
use perfy_testkit::prop::values_in_ranges;
use perfy_wire::broker::{RmField, RmSample};

/// The version of the judgement at which the broker's verdicts last changed: 4, when a stored reading of 0 in a field
/// the CPU reports started to refuse the record (item 304, DEC-220); 3, when a value outside its range in a field the
/// collector does not store was dropped instead of refusing the record, and each stored field was judged as the store
/// keeps it (integration security review M1 and I1); 2, when its helper started to apply the whole judgement (a limit
/// above its ceiling or a value outside its range refuses the record, item 301).
const BROKER_VERDICTS: u32 = 4;

/// A record of a desktop CPU at work with `changes` applied, as the shim gives it (-1: absent).
fn record(changes: &[(RmField, f64)]) -> RmSample {
    let desktop = [
        (RmField::Temperature, 47.875),
        (RmField::PptValue, 45.5),
        (RmField::PptLimit, 200.0),
        (RmField::TdcValue, 31.2),
        (RmField::TdcLimit, 160.0),
        (RmField::EdcValue, 52.4),
        (RmField::EdcLimit, 225.0),
        (RmField::HtcLimit, 95.0),
        (RmField::PeakCoreVoltage, 1.244),
        (RmField::SocVoltage, 1.025),
    ];
    let mut raw = [-1.0; RmField::COUNT];
    for (field, value) in desktop.iter().chain(changes) {
        if let Some(slot) = RmField::ALL
            .iter()
            .position(|f| f == field)
            .and_then(|at| raw.get_mut(at))
        {
            *slot = *value;
        }
    }
    RmSample::from_raw(16, &raw)
}

/// The record as `perfy_model::rmsdk::judge` takes it: the judgement's fields are in the shim's record order.
fn values(sample: &RmSample) -> Values {
    sample.values.map(|v| v.map(f64::from))
}

#[test]
fn the_judgement_takes_the_fields_in_the_broker_record_order() {
    let broker: Vec<String> = RmField::ALL.iter().map(|f| format!("{f:?}")).collect();
    let model: Vec<String> = FIELDS.iter().map(|f| format!("{f:?}")).collect();
    assert_eq!(broker, model);
}

/// The version is the one at which the broker's verdicts last changed. A change that makes the broker refuse or drop
/// something else raises `perfy_model::rmsdk::VERSION` and [`BROKER_VERDICTS`] together.
#[test]
fn the_version_is_the_one_of_the_brokers_verdicts() {
    assert_eq!(
        rmsdk::VERSION,
        BROKER_VERDICTS,
        "the broker's verdicts changed with the judgement: raise BROKER_VERDICTS with perfy_model::rmsdk::VERSION, \
         so that the store's repair judges the records the broker stored before the change"
    );
}

/// Over records drawn as the judgement's own property test draws them (absent fields, absurd values, the edges of each
/// field's range and values inside it), sent through the shim's record (-1 and values that are not finite are
/// absent, the rest an `f32`), with a random set of fields the CPU reported (item 304): the broker refuses a record
/// exactly when the judgement does, for the same reason, and keeps every other one with the judgement's dropped
/// fields left out.
#[test]
fn the_broker_gives_the_judgements_verdict_on_any_record() {
    let ranges = FIELDS.map(Field::range);
    check("rmsdk-broker-verdict", 20_000, |rng, _| {
        let drawn = values_in_ranges(rng, &ranges);
        let reported = FIELDS
            .into_iter()
            .filter(|_| rng.below(2) == 1)
            .fold(Reported::NONE, Reported::with);
        let sample = RmSample::from_raw(16, &drawn.map(|v| v.unwrap_or(-1.0)));
        match (
            judge(sample.clone(), reported),
            rmsdk::judge(&values(&sample), reported),
        ) {
            (Ok(kept), Verdict::Keep(dropped)) => {
                for field in FIELDS {
                    let read = sample.values.get(field.index()).copied().flatten();
                    let expected = if dropped.contains(field) { None } else { read };
                    let sent = kept.values.get(field.index()).copied().flatten();
                    if sent != expected {
                        return Err(format!(
                            "{field:?}: the broker sent {sent:?}, the judgement keeps {expected:?}: {sample:?}"
                        ));
                    }
                }
                Ok(())
            }
            // Compared as text: a refusal of a NaN holds a NaN, which equals nothing (none reaches a sample).
            (Err(got), Verdict::Refuse(expected))
                if format!("{got:?}") == format!("{expected:?}") =>
            {
                Ok(())
            }
            (got, expected) => Err(format!(
                "the broker's {got:?}, the judgement's {expected:?}: {sample:?}"
            )),
        }
    });
}

/// The records the store held on 2026-11-06 and 2026-11-10 that only check 3 of the judgement refuses (a limit above
/// its ceiling, a reading outside its range): the broker refuses them, as the repair does.
#[test]
fn the_broker_refuses_what_only_the_whole_judgement_refuses() {
    for changes in [
        [(RmField::EdcLimit, 1.8e6)],
        [(RmField::TdcLimit, 5.0e4)],
        [(RmField::PptLimit, 7.8e8)],
        [(RmField::SocVoltage, 2.34)],
        [(RmField::SocVoltage, 0.04)],
    ] {
        let sample = record(&changes);
        assert!(
            rmsdk::judge(&values(&sample), Reported::NONE).is_refused(),
            "{changes:?}: the whole judgement refuses it"
        );
        assert!(
            judge(sample, Reported::NONE).is_err(),
            "{changes:?}: the broker refuses it"
        );
    }
}

/// Item 305: a record of readings with a single limit below 0 other than the PPT limit, which the judgement of version
/// 3 kept with the limit dropped: the broker refuses it whatever the CPU reports, as the repair does.
#[test]
fn the_broker_refuses_a_single_limit_below_0() {
    for field in [RmField::TdcLimit, RmField::EdcLimit, RmField::HtcLimit] {
        let sample = record(&[(field, -2.0)]);
        for reported in [
            Reported::NONE,
            FIELDS.into_iter().fold(Reported::NONE, Reported::with),
        ] {
            assert!(
                matches!(
                    rmsdk::judge(&values(&sample), reported),
                    Verdict::Refuse(rmsdk::Refusal::NegativeLimit(..))
                ),
                "{field:?}: the whole judgement refuses it"
            );
            assert!(
                matches!(
                    judge(sample.clone(), reported),
                    Err(rmsdk::Refusal::NegativeLimit(..))
                ),
                "{field:?}: the broker refuses it"
            );
        }
    }
}

/// Item 304: the records of 2026-11-06 and 2026-11-09 that the judgement of version 3 kept beside readings of 0 (a PPT
/// of 4.4 W beside a Tctl and core and SoC voltages of 0; a PPT of 2 979.6 W beside an EDC of 0, sensors.md §3.4): the
/// broker of a CPU that reports those fields refuses them, as the repair does on a store that holds them.
#[test]
fn the_broker_refuses_a_reading_of_0_in_a_field_the_cpu_reports() {
    let reported = FIELDS.into_iter().fold(Reported::NONE, Reported::with);
    for changes in [
        vec![
            (RmField::Temperature, 0.0),
            (RmField::PptValue, 4.4),
            (RmField::PeakCoreVoltage, 0.0),
            (RmField::SocVoltage, 0.0),
        ],
        vec![(RmField::PptValue, 2_979.6), (RmField::EdcValue, 0.0)],
    ] {
        let sample = record(&changes);
        assert!(
            !rmsdk::judge(&values(&sample), Reported::NONE).is_refused(),
            "{changes:?}: version 3 kept it"
        );
        assert!(
            rmsdk::judge(&values(&sample), reported).is_refused(),
            "{changes:?}: the whole judgement refuses it"
        );
        assert!(
            judge(sample, reported).is_err(),
            "{changes:?}: the broker refuses it"
        );
    }
}
