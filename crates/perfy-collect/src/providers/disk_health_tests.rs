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
                assert_eq!(descs.len(), provider.disks.len() * p.metrics().len());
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
