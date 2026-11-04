#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_win::storage::SmartAttribute;
use std::collections::HashSet;
use std::time::Instant;

fn health() -> NvmeHealth {
    NvmeHealth {
        critical_warning: 0,
        composite_kelvin: 316,
        available_spare: 100,
        available_spare_threshold: 10,
        percentage_used: 3,
        data_units_read: 10,
        data_units_written: 1_000,
        power_cycles: 5,
        power_on_hours: 1_000,
        unsafe_shutdowns: 38,
        media_errors: 0,
        warning_temp_minutes: 0,
        critical_temp_minutes: 0,
        sensors_kelvin: [0; 8],
        thermal_transitions: [0, 0],
        thermal_seconds: [10, 20],
    }
}

fn value(o: Out) -> f64 {
    match o {
        Out::Value(v, SampleFlags::NONE) => v,
        other => panic!("expected a plain value, got {other:?}"),
    }
}

#[test]
fn nvme_gauges_convert_kelvin_and_percentages() {
    let out = nvme_values(&health(), None);
    assert_eq!(
        value(out[0]),
        43.0,
        "316 K, on the 1 °C grid the store keeps (BC-315)"
    );
    assert!((value(out[1]) - 0.03).abs() < 1e-12);
    assert_eq!(value(out[2]), 1.0);
    assert_eq!(value(out[3]), 0.0);
    assert_eq!(value(out[4]), 0.0);
    assert_eq!(
        value(out[5]),
        38.0,
        "lifetime count, valid on the first sample"
    );
}

/// Regression (BC-02): the deltas of the first read are invalid with RESET, never zero or the lifetime total.
#[test]
fn nvme_deltas_of_the_first_read_are_invalid_with_reset() {
    let out = nvme_values(&health(), None);
    assert_eq!(out[6], Out::Invalid(SampleFlags::RESET));
    assert_eq!(out[7], Out::Invalid(SampleFlags::RESET));
}

#[test]
fn nvme_deltas_count_bytes_written_and_throttle_seconds() {
    let prev = NvmeCounters::of(&health());
    let mut h = health();
    h.data_units_written += 4;
    h.thermal_seconds = [13, 20];
    let out = nvme_values(&h, Some(&prev));
    assert_eq!(value(out[6]), 4.0 * 512_000.0);
    assert_eq!(value(out[7]), 3.0);
}

/// Regression (BC-05): a counter that went backwards (drive replaced behind the same key, firmware reset) is
/// a RESET for that delta only; a 32-bit thermal counter that wraps gives the wrapped difference.
#[test]
fn nvme_counter_decrease_is_a_reset_and_32_bit_wrap_is_handled() {
    let mut prev = NvmeCounters::of(&health());
    prev.thermal_seconds = [u32::MAX - 1, 0];
    let mut h = health();
    h.data_units_written = 10;
    h.thermal_seconds = [3, 0];
    let out = nvme_values(&h, Some(&prev));
    assert_eq!(out[6], Out::Invalid(SampleFlags::RESET));
    assert_eq!(value(out[7]), 5.0, "wrapped");
}

/// BC-08: a composite temperature of 0 K is "not reported" (absent, no flag). DEC-125 (BC-551): a spare above
/// 100 % or an absurd temperature is kept as read for the runtime's plausibility check (they were source errors).
#[test]
fn nvme_sentinels_are_absent_and_nonsense_is_kept() {
    let mut h = health();
    h.composite_kelvin = 0;
    h.available_spare = 101;
    let out = nvme_values(&h, None);
    assert_eq!(out[0], Out::Invalid(SampleFlags::NONE));
    assert_eq!(value(out[2]), 1.01);
    h.composite_kelvin = 1000;
    assert_eq!(value(nvme_values(&h, None)[0]), 727.0);
    h.percentage_used = 255;
    assert_eq!(value(nvme_values(&h, None)[1]), 2.55, "wear may exceed 1");
}

fn smart(attrs: &[(u8, u64)]) -> PredictFailure {
    PredictFailure {
        predict_failure: false,
        attributes: attrs
            .iter()
            .map(|&(id, raw)| SmartAttribute {
                id,
                current: 100,
                worst: 100,
                raw,
            })
            .collect(),
    }
}

#[test]
fn ata_values_read_statistics_and_smart_attributes() {
    let stats = AtaStatistics {
        current_celsius: Some(32),
        ..AtaStatistics::default()
    };
    // Attribute 194 packs minimum and maximum in its upper bytes (0x0B_0000_0020 here: 32 degrees).
    let s = smart(&[
        (5, 0),
        (194, 0x0B_0000_0020),
        (197, 0),
        (198, 0),
        (199, 746),
    ]);
    let out = ata_values(Some(&stats), Some(&s));
    assert_eq!(value(out[0]), 32.0);
    assert_eq!(value(out[1]), 0.0);
    assert_eq!(value(out[4]), 746.0, "lifetime CRC count");
    let out = ata_values(None, Some(&s));
    assert_eq!(
        value(out[0]),
        32.0,
        "temperature from the low byte of SMART 194"
    );
}

#[test]
fn ata_missing_attributes_are_invalid_without_a_flag_and_failed_reads_are_errors() {
    let out = ata_values(None, Some(&smart(&[(199, 3)])));
    assert_eq!(
        out[0],
        Out::Invalid(SampleFlags::NONE),
        "no temperature source"
    );
    assert_eq!(out[1], Out::Invalid(SampleFlags::NONE), "no attribute 5");
    assert_eq!(value(out[4]), 3.0);
    let out = ata_values(None, None);
    assert!(
        out.iter()
            .all(|&o| o == Out::Invalid(SampleFlags::SOURCE_ERROR))
    );
    let hot = AtaStatistics {
        current_celsius: Some(-100),
        ..AtaStatistics::default()
    };
    assert_eq!(
        ata_values(Some(&hot), None)[0],
        Out::Value(-100.0, SampleFlags::NONE),
        "DEC-125: an implausible temperature is kept for the plausibility check"
    );
}

/// PG-03: a SATA SSD's wear is statistics page 7's Percentage Used Endurance Indicator as a ratio (as NVMe's), up
/// to 2.55 once used up; a drive without the value (a hard disk lists no page 7) gives an invalid value without a
/// flag, and a failed statistics read a source error, whatever SMART gives.
#[test]
fn ata_wear_is_page_7_as_a_ratio() {
    let wear = |p: Option<u8>| {
        let stats = AtaStatistics {
            percentage_used: p,
            ..AtaStatistics::default()
        };
        ata_values(Some(&stats), None)[5]
    };
    assert_eq!(wear(Some(37)), Out::Value(0.37, SampleFlags::NONE));
    assert_eq!(wear(Some(0)), Out::Value(0.0, SampleFlags::NONE));
    assert_eq!(wear(Some(255)), Out::Value(2.55, SampleFlags::NONE));
    assert_eq!(wear(None), Out::Invalid(SampleFlags::NONE));
    assert_eq!(
        ata_values(None, Some(&smart(&[(199, 3)])))[5],
        Out::Invalid(SampleFlags::SOURCE_ERROR)
    );
    assert_eq!(ATA_METRICS[5], "disk.wear");
}

fn key(model: &str) -> EntityKey {
    EntityKey::disk(model, "S0").unwrap()
}

fn slot(model: &str, offered: Vec<usize>) -> Slot {
    Slot {
        entity: key(model),
        prev: None,
        offered,
    }
}

fn metric_names(provider: &DiskHealth, model: &str) -> Vec<String> {
    provider
        .describe()
        .iter()
        .filter(|d| d.key.entity == key(model))
        .map(|d| d.key.metric.as_str().to_owned())
        .collect()
}

/// LV-01 (BC-2870): a hard disk lists no statistics page 7, so it gets no wear series (it would be described and
/// never written, which `Now` shows as a source problem); a solid-state drive keeps it, whether the class or the
/// statistics say so.
#[test]
fn ata_wear_is_described_only_for_drives_that_offer_it() {
    let hdd_stats = AtaStatistics {
        listed: Some(storage::AtaPages::default()),
        current_celsius: Some(31),
        ..AtaStatistics::default()
    };
    let hdd = ata_offered(Some(false), Some(&hdd_stats), None);
    let ssd = ata_offered(Some(true), Some(&AtaStatistics::default()), None);
    let unknown_class_with_page_7 = ata_offered(
        None,
        Some(&AtaStatistics {
            percentage_used: Some(4),
            ..AtaStatistics::default()
        }),
        None,
    );
    let provider = DiskHealth {
        protocol: Protocol::Ata,
        disks: vec![
            slot("Example HDD", hdd),
            slot("Example SSD", ssd),
            slot("Example Odd", unknown_class_with_page_7),
        ],
        changed: false,
    };
    let wear = "disk.wear".to_owned();
    assert!(!metric_names(&provider, "Example HDD").contains(&wear));
    assert_eq!(
        metric_names(&provider, "Example HDD").len(),
        5,
        "the five other series stay"
    );
    assert!(metric_names(&provider, "Example SSD").contains(&wear));
    assert!(metric_names(&provider, "Example Odd").contains(&wear));
    // A drive that could not be read says nothing about page 7: a hard disk or an unknown class gets no wear.
    assert!(!ata_offered(Some(false), None, None).contains(&ATA_WEAR));
    assert!(!ata_offered(None, None, None).contains(&ATA_WEAR));
    assert!(ata_offered(Some(true), None, None).contains(&ATA_WEAR));
}

/// BC-2870: a SMART attribute that a successful read did not contain gets no series (a drive that reports no
/// attribute 198 would otherwise carry a series never written); a failed or missing SMART read says nothing, so
/// every attribute stays offered; the temperature is dropped only when both of its sources were read and give none.
#[test]
fn ata_series_without_data_on_a_successful_read_are_not_described() {
    let with_temp = AtaStatistics {
        current_celsius: Some(30),
        ..AtaStatistics::default()
    };
    let no_temp = AtaStatistics::default();
    let some_attributes = smart(&[(5, 0), (199, 3)]);
    let offered = ata_offered(Some(false), Some(&with_temp), Some(&some_attributes));
    assert_eq!(offered, vec![0, 1, 4], "temperature, 5 and 199");
    assert_eq!(
        ata_offered(Some(false), Some(&no_temp), Some(&some_attributes)),
        vec![1, 4],
        "no temperature in either source"
    );
    let temp_in_smart = smart(&[(194, 31)]);
    assert!(ata_offered(Some(false), Some(&no_temp), Some(&temp_in_smart)).contains(&TEMP));
    assert_eq!(
        ata_offered(Some(false), Some(&no_temp), None),
        vec![0, 1, 2, 3, 4],
        "a failed SMART read says nothing"
    );
    assert_eq!(
        ata_offered(Some(false), None, Some(&some_attributes)),
        vec![0, 1, 4],
        "a failed statistics read says nothing about the temperature"
    );
}

/// BC-2870: an NVMe drive that leaves its composite temperature at the 0 K "not reported" value gets no
/// temperature series; every other series of the health log exists on every drive.
#[test]
fn nvme_temperature_is_described_only_when_the_drive_reports_it() {
    assert_eq!(nvme_offered(Some(&health())), (0..8).collect::<Vec<_>>());
    let mut silent = health();
    silent.composite_kelvin = 0;
    assert_eq!(nvme_offered(Some(&silent)), (1..8).collect::<Vec<_>>());
    assert_eq!(nvme_offered(None), (0..8).collect::<Vec<_>>());
}

/// With drives that describe different numbers of series the local indexes stay contiguous across them, and each
/// value lands on its own series: the SSD's values start right after the HDD's five.
#[test]
fn local_indexes_follow_each_drives_own_series() {
    let provider = DiskHealth {
        protocol: Protocol::Ata,
        disks: vec![
            slot("Example HDD", vec![0, 1, 2, 3, 4]),
            slot("Example SSD", vec![0, 1, 2, 3, 4, 5]),
            // A list with gaps (a drive without SMART 197 and 199 and without a temperature): the values are
            // taken by position in the protocol's list, not by their order in the offered list (LV1-SR-02).
            slot("Example Gaps", vec![1, 3, 5]),
        ],
        changed: false,
    };
    let values = |tag: f64| -> Vec<Out> {
        (0..6)
            .map(|k| Out::Value(tag + k as f64, SampleFlags::NONE))
            .collect()
    };
    let mut out = FrameWriter::new();
    let next = provider.write(&mut out, 0, 0, &values(100.0));
    assert_eq!(next, 5);
    let next = provider.write(&mut out, 1, next, &values(200.0));
    assert_eq!(next, 11);
    let end = provider.write(&mut out, 2, next, &values(300.0));
    assert_eq!(end, 14);
    let got: Vec<(usize, Option<f64>)> = out.entries().iter().map(|&(i, v, _)| (i, v)).collect();
    let want: Vec<(usize, Option<f64>)> = (0..5)
        .map(|k| (k, Some(100.0 + k as f64)))
        .chain((0..6).map(|k| (5 + k, Some(200.0 + k as f64))))
        .chain([(11, Some(301.0)), (12, Some(303.0)), (13, Some(305.0))])
        .collect();
    assert_eq!(got, want);
    assert_eq!(provider.describe().len(), end);
    assert_eq!(
        metric_names(&provider, "Example Gaps"),
        ["disk.reallocated", "disk.uncorrectable", "disk.wear"]
    );
}

#[test]
fn bus_types_map_to_protocols() {
    assert_eq!(Protocol::of_bus(17), Some(Protocol::Nvme));
    assert_eq!(Protocol::of_bus(11), Some(Protocol::Ata));
    assert_eq!(Protocol::of_bus(3), Some(Protocol::Ata));
    for other in [0, 7, 8, 13, 99] {
        assert_eq!(Protocol::of_bus(other), None, "{other}");
    }
}

/// Every series of both protocols is a catalogue row on a disk entity, with the cadence of a known group.
#[test]
fn every_health_series_is_in_the_catalogue() {
    let entity = EntityKey::disk("Example SSD", "S0").unwrap();
    for p in [Protocol::Nvme, Protocol::Ata] {
        for m in p.metrics() {
            assert!(
                metrics::desc(m, entity.clone(), p.source()).is_ok(),
                "{m} / {}",
                p.source()
            );
        }
        assert!(crate::groups::group_for_period(p.cadence().period_us).is_some());
    }
}

/// LD-02 (BC-2300): the window waits for a first health sample by the period the catalogue's table gives
/// (`perfy_model::metrics::SLOW_SOURCES`); a cadence changed here without the table would make it call the drives'
/// health late too early, or too late.
#[test]
fn the_health_cadences_are_the_ones_the_window_waits_for() {
    for p in [Protocol::Nvme, Protocol::Ata] {
        assert_eq!(
            metrics::slow_period_us(p.source()),
            Some(p.cadence().period_us),
            "{}",
            p.source()
        );
    }
}

// --- os and hw tests -----------------------------------------------------------------------------------

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(0),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

fn check_entries(n: usize, out: &FrameWriter) {
    let mut seen = HashSet::new();
    for &(i, v, _) in out.entries() {
        assert!(i < n, "index {i} outside describe()");
        assert!(seen.insert(i), "index {i} written twice");
        if let Some(v) = v {
            assert!(v.is_finite());
        }
    }
    assert_eq!(seen.len(), n, "every series gets an entry");
}

/// Valid on any Windows 11 PC: each factory either runs and writes one entry per described series, or reports
/// a disk without health support as `Unavailable` with a reason, without panicking.
#[test]
fn os_health_providers_run_or_report_unavailable_cleanly() {
    for p in [Protocol::Nvme, Protocol::Ata] {
        match DiskHealth::new(p) {
            Ok(mut provider) => {
                let descs = provider.describe();
                assert_eq!(
                    descs.len(),
                    provider
                        .disks
                        .iter()
                        .map(|d| d.offered.len())
                        .sum::<usize>()
                );
                assert!(descs.iter().all(|d| d.key.entity.kind() == "disk"));
                let mut out = FrameWriter::new();
                provider.sample(&ctx(), &mut out).unwrap();
                check_entries(descs.len(), &out);
            }
            Err(ProviderError::Unavailable { reason, detail }) => {
                assert!(
                    matches!(
                        reason,
                        ReasonCode::NotPresent
                            | ReasonCode::NotSupported
                            | ReasonCode::NeedsElevation
                    ),
                    "{p:?}: {reason:?} {detail}"
                );
            }
            Err(e) => panic!("{p:?}: {e}"),
        }
    }
}

/// This machine: the NVMe disk (Samsung SN850X) and the SATA HDD (Western Digital WD80EAAZ, UDMA CRC count 746
/// on 2026-10-03) answer non-elevated, with values in physical ranges; the NVMe read fits its 30 s lane easily.
#[test]
fn hw_nvme_and_sata_health_in_physical_ranges() {
    let mut nvme = DiskHealth::new(Protocol::Nvme).unwrap();
    let mut out = FrameWriter::new();
    nvme.sample(&ctx(), &mut out).unwrap();
    let start = Instant::now();
    out.clear();
    nvme.sample(&ctx(), &mut out).unwrap();
    let nvme_ms = start.elapsed().as_secs_f64() * 1e3;
    let get =
        |out: &FrameWriter, i: usize| out.entries().iter().find(|e| e.0 == i).and_then(|e| e.1);
    let temp = get(&out, 0).expect("NVMe temperature");
    assert!((15.0..=85.0).contains(&temp), "{temp}");
    let wear = get(&out, 1).expect("wear");
    assert!((0.0..=1.0).contains(&wear), "{wear}");
    assert!(
        get(&out, 6).is_some(),
        "bytes written: valid on the second read"
    );
    let mut ata = DiskHealth::new(Protocol::Ata).unwrap();
    let start = Instant::now();
    out.clear();
    ata.sample(&ctx(), &mut out).unwrap();
    let ata_ms = start.elapsed().as_secs_f64() * 1e3;
    if let Some(temp) = get(&out, 0) {
        assert!((10.0..=60.0).contains(&temp), "{temp}");
        let crc = get(&out, 4).expect("UDMA CRC count");
        assert!(crc >= 746.0, "{crc}");
    } else {
        eprintln!("the HDD is spun down: not queried");
    }
    eprintln!("disk health: NVMe read {nvme_ms:.2} ms, ATA read {ata_ms:.1} ms");
    assert!(nvme_ms < 50.0);
    assert!(ata_ms < 2_000.0);
}
