//! Item 301 review F3: the store's one-time repair of the Ryzen Master records (`perfy-store` `rmsdk_repair`)
//! judges only the records stored before the first start of a build that has it (its cover). The later records are
//! this broker's, judged by [`judge`], which applies checks 1 and 2 of `perfy_model::rmsdk::judge` and drops the
//! readings of 0 (sensors.md §3.4). A change that makes the broker refuse what only the whole judgement refuses
//! leaves the records the broker stored before it as they are, unless the same change raises
//! `perfy_model::rmsdk::VERSION`, which runs the repair again with a cover of its own (storage.md §10). Raising it is
//! right as well when both ship in one release: the repair then runs once, under the new version.

use super::rmsdk_helper::judge;
use perfy_model::rmsdk::{self, FIELDS, Values};
use perfy_wire::broker::{RmField, RmSample};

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
    std::array::from_fn(|i| sample.values.get(i).copied().flatten().map(f64::from))
}

#[test]
fn the_judgement_takes_the_fields_in_the_broker_record_order() {
    let broker: Vec<String> = RmField::ALL.iter().map(|f| format!("{f:?}")).collect();
    let model: Vec<String> = FIELDS.iter().map(|f| format!("{f:?}")).collect();
    assert_eq!(broker, model);
}

/// Records that only check 3 of the judgement refuses (a limit above its ceiling, a reading outside its range), as
/// the store held them on 2026-11-06 and 2026-11-10: while the broker keeps them, the repair's version may stay; once
/// it refuses one, the version must have been raised.
#[test]
fn the_repair_version_is_raised_when_the_broker_refuses_more() {
    for changes in [
        [(RmField::EdcLimit, 1.8e6)],
        [(RmField::TdcLimit, 5.0e4)],
        [(RmField::PptLimit, 7.8e8)],
        [(RmField::SocVoltage, 2.34)],
        [(RmField::SocVoltage, 0.04)],
    ] {
        let sample = record(&changes);
        assert!(
            rmsdk::judge(&values(&sample)).is_refused(),
            "{changes:?}: the whole judgement refuses it"
        );
        let refused = judge(sample).is_err();
        assert!(
            !refused || rmsdk::VERSION >= 2,
            "{changes:?}: the broker now refuses what only the whole judgement refuses: raise \
             perfy_model::rmsdk::VERSION in the same change, so that the store's repair judges the records the \
             broker stored before it"
        );
    }
}
