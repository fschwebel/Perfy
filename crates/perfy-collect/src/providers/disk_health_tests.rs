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
        hours: None,
        back: None,
        offered,
        pending: None,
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
        departed: Vec::new(),
        changed: false,
        access: Access::os(Protocol::Ata),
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
        departed: Vec::new(),
        changed: false,
        access: Access::os(Protocol::Ata),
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

// --- the power state and the deadline of a health read (S-F08) ----------------------------------------------

#[test]
fn a_device_that_windows_powered_down_is_not_queried() {
    for protocol in [Protocol::Nvme, Protocol::Ata] {
        let queried = std::cell::Cell::new(false);
        let got = reading(
            protocol,
            Ok(false),
            || {
                queried.set(true);
                Ok(health())
            },
            || {
                queried.set(true);
                (None, None)
            },
        );
        assert!(matches!(got, Reading::SpunDown), "{protocol:?}");
        assert!(!queried.get(), "{protocol:?}: no device command");
    }
}

#[test]
fn a_power_state_that_cannot_be_read_does_not_stop_the_query() {
    let unknown = Err(perfy_win::Error::Timeout {
        api: "GetDevicePowerState",
    });
    let got = reading(Protocol::Nvme, unknown, || Ok(health()), || (None, None));
    assert!(matches!(got, Reading::Nvme(Ok(_))));
}

/// What a scripted disk does when it is read.
#[derive(Clone, Copy)]
enum Disk {
    /// Answers with a health log whose data units written are the count of reads so far times 1 000.
    Answers,
    /// Does not answer until the script is released.
    Hangs,
    /// The read panics.
    Panics,
    /// Powered down on its second read, answering on the others.
    PoweredDownOnce,
    /// Answers a log of zeros on its second read (item 309, ING-11), a log on the others.
    ZeroedOnce,
    /// Answers a log of zeros on every read.
    Zeroed,
    /// Answers a log whose power-on hours are one below the others' on its second read.
    HoursBackOnce,
    /// Answers a log whose power-on hours are one below the first read's on every read after the first.
    HoursBackStays,
    /// After the first read, answers a log whose power-on hours are one below the first read's on the even reads and
    /// fails the odd ones.
    HoursBackBetweenFailures,
    /// After the first read, answers logs whose power-on hours went back and disagree: 999, 500, 999, 500, ...
    HoursBackDisagree,
}

/// An NVMe health log of zeros: what a driver that answers the query with success and a zeroed page returns.
fn zeroed() -> NvmeHealth {
    NvmeHealth {
        critical_warning: 0,
        composite_kelvin: 0,
        available_spare: 0,
        available_spare_threshold: 0,
        percentage_used: 0,
        data_units_read: 0,
        data_units_written: 0,
        power_cycles: 0,
        power_on_hours: 0,
        unsafe_shutdowns: 0,
        media_errors: 0,
        warning_temp_minutes: 0,
        critical_temp_minutes: 0,
        sensors_kelvin: [0; 8],
        thermal_transitions: [0, 0],
        thermal_seconds: [0, 0],
    }
}

/// NVMe disks 0, 1, ... of a script, the reads started per disk, and the release of the reads that hang.
struct Script {
    access: Access,
    started: Arc<Vec<std::sync::atomic::AtomicUsize>>,
    release: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    /// The disks the enumeration lists (all at first).
    present: Arc<std::sync::Mutex<Vec<bool>>>,
}

impl Script {
    fn new(disks: &[Disk], deadline: Duration, budget: Duration) -> Script {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let found: Vec<Found> = (0..disks.len())
            .map(|i| Found {
                number: i as u32,
                entity: key(&format!("Example NVMe {i}")),
                protocol: Protocol::Nvme,
            })
            .collect();
        let started: Arc<Vec<AtomicUsize>> =
            Arc::new(disks.iter().map(|_| AtomicUsize::new(0)).collect());
        let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let (disks, counts, gate) = (disks.to_vec(), Arc::clone(&started), Arc::clone(&release));
        let read = move |_: Protocol, number: u32| {
            let i = number as usize;
            let n = counts[i].fetch_add(1, Ordering::SeqCst) + 1;
            let answer = || {
                Ok(Reading::Nvme(Ok(NvmeHealth {
                    data_units_written: n as u64 * 1_000,
                    ..health()
                })))
            };
            match disks[i] {
                Disk::Answers => answer(),
                Disk::Hangs => {
                    let (released, changed) = &*gate;
                    let mut open = released.lock().unwrap();
                    while !*open {
                        open = changed.wait(open).unwrap();
                    }
                    answer()
                }
                Disk::Panics => panic!("injected fault: disk read"),
                Disk::PoweredDownOnce if n == 2 => Ok(Reading::SpunDown),
                Disk::PoweredDownOnce => answer(),
                Disk::ZeroedOnce if n == 2 => Ok(Reading::Nvme(Ok(zeroed()))),
                Disk::Zeroed => Ok(Reading::Nvme(Ok(zeroed()))),
                Disk::ZeroedOnce => answer(),
                Disk::HoursBackOnce if n == 2 => Ok(Reading::Nvme(Ok(NvmeHealth {
                    power_on_hours: health().power_on_hours - 1,
                    data_units_written: n as u64 * 1_000,
                    ..health()
                }))),
                Disk::HoursBackOnce => answer(),
                Disk::HoursBackStays if n >= 2 => Ok(Reading::Nvme(Ok(NvmeHealth {
                    power_on_hours: health().power_on_hours - 1,
                    data_units_written: n as u64 * 1_000,
                    ..health()
                }))),
                Disk::HoursBackStays => answer(),
                Disk::HoursBackBetweenFailures if n >= 2 && n % 2 == 0 => {
                    Ok(Reading::Nvme(Ok(NvmeHealth {
                        power_on_hours: health().power_on_hours - 1,
                        data_units_written: n as u64 * 1_000,
                        ..health()
                    })))
                }
                Disk::HoursBackBetweenFailures if n >= 2 => Err(perfy_win::Error::Timeout {
                    api: "disk health query",
                }),
                Disk::HoursBackBetweenFailures => answer(),
                Disk::HoursBackDisagree if n >= 2 => Ok(Reading::Nvme(Ok(NvmeHealth {
                    power_on_hours: if n % 2 == 0 { 999 } else { 500 },
                    data_units_written: n as u64 * 1_000,
                    ..health()
                }))),
                Disk::HoursBackDisagree => answer(),
            }
        };
        let present = Arc::new(std::sync::Mutex::new(vec![true; found.len()]));
        let listed = Arc::clone(&present);
        Script {
            access: Access {
                enumerate: Arc::new(move || {
                    let listed = listed.lock().unwrap();
                    found
                        .iter()
                        .filter(|f| listed[f.number as usize])
                        .cloned()
                        .collect()
                }),
                read: Arc::new(read),
                solid_state: Arc::new(|_| Some(true)),
                // The scripted reads wait in no I/O: there is nothing to give up.
                give_up: Arc::new(|_| {}),
                deadline,
                budget,
            },
            started,
            release,
            present,
        }
    }

    /// Lists only the disks `shown` from now on (a removal, or a return).
    fn show(&self, shown: &[usize]) {
        let mut present = self.present.lock().unwrap();
        for (i, p) in present.iter_mut().enumerate() {
            *p = shown.contains(&i);
        }
    }

    fn provider(&self) -> DiskHealth {
        DiskHealth::with_access(Protocol::Nvme, self.access.clone()).expect("a disk answers")
    }

    fn started(&self, disk: usize) -> usize {
        self.started[disk].load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Lets the reads that hang return.
    fn release(&self) {
        *self.release.0.lock().unwrap() = true;
        self.release.1.notify_all();
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        self.release();
    }
}

/// One tick of `provider`: per disk, the entries of its series as (value, flags), in series order.
fn tick(provider: &mut DiskHealth) -> Vec<Vec<(Option<f64>, SampleFlags)>> {
    tick_noted(provider).0
}

/// [tick], and the degraded note the tick left on its writer.
type Noted = (
    Vec<Vec<(Option<f64>, SampleFlags)>>,
    Option<(ReasonCode, String)>,
);
fn tick_noted(provider: &mut DiskHealth) -> Noted {
    let mut out = FrameWriter::new();
    provider.sample(&ctx(), &mut out).unwrap();
    let note = out.take_degraded();
    let mut entries: Vec<_> = out.entries().to_vec();
    entries.sort_by_key(|e| e.0);
    let mut per_disk = Vec::new();
    let mut rest = entries.as_slice();
    for d in &provider.disks {
        let (mine, others) = rest.split_at(d.offered.len());
        per_disk.push(mine.iter().map(|&(_, v, f)| (v, f)).collect());
        rest = others;
    }
    (per_disk, note)
}

const SHORT: Duration = Duration::from_millis(100);
const LONG: Duration = Duration::from_secs(30);
/// Position of `disk.written` among the NVMe series.
const WRITTEN: usize = 6;

fn all_source_errors(entries: &[(Option<f64>, SampleFlags)]) -> bool {
    !entries.is_empty()
        && entries
            .iter()
            .all(|e| *e == (None, SampleFlags::SOURCE_ERROR))
}

/// Fault battery, "hang": a drive that does not answer is left at the deadline, its series are source errors,
/// and the other disk is read on every tick.
#[test]
fn a_disk_that_does_not_answer_is_left_at_its_deadline_and_the_other_is_read() {
    let script = Script::new(&[Disk::Hangs, Disk::Answers], SHORT, LONG);
    let start = Instant::now();
    let mut provider = script.provider();
    let got = tick(&mut provider);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "not held: {:?}",
        start.elapsed()
    );
    assert!(all_source_errors(&got[0]), "{:?}", got[0]);
    assert_eq!(
        got[1][0],
        (Some(316.0 - 273.0), SampleFlags::NONE),
        "the other disk's temperature"
    );
}

#[test]
fn no_other_read_of_a_disk_is_started_while_one_is_out() {
    let script = Script::new(&[Disk::Hangs, Disk::Answers], SHORT, LONG);
    let mut provider = script.provider();
    for _ in 0..3 {
        tick(&mut provider);
    }
    assert_eq!(
        script.started(0),
        1,
        "one query of the hung disk, at the start"
    );
    assert_eq!(
        script.started(1),
        4,
        "the other disk at the start and on each tick"
    );
}

#[test]
fn the_reads_of_a_disk_go_on_once_its_query_has_returned() {
    let script = Script::new(&[Disk::Hangs, Disk::Answers], SHORT, LONG);
    let mut provider = script.provider();
    assert!(all_source_errors(&tick(&mut provider)[0]));
    script.release();
    // The query that was out returns; the tick that finds it returned reads the disk again.
    let start = Instant::now();
    let read_again = loop {
        let got = tick(&mut provider);
        if !all_source_errors(&got[0]) {
            break got;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the query never returned"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(read_again[0][0], (Some(316.0 - 273.0), SampleFlags::NONE));
    assert_eq!(
        script.started(0),
        2,
        "the query that was out, then one new read"
    );
}

/// Requests to give up a read that do not return until the gate opens (on its drop too); they are counted.
struct StuckRequests {
    made: Arc<std::sync::atomic::AtomicUsize>,
    gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl StuckRequests {
    /// Makes the requests of `script` block.
    fn of(script: &mut Script) -> StuckRequests {
        let stuck = StuckRequests {
            made: Arc::default(),
            gate: Arc::default(),
        };
        let (made, gate) = (Arc::clone(&stuck.made), Arc::clone(&stuck.gate));
        script.access.give_up = Arc::new(move |_| {
            made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let open = gate.0.lock().unwrap();
            drop(gate.1.wait_while(open, |open| !*open).unwrap());
        });
        stuck
    }

    fn made(&self) -> usize {
        self.made.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}

impl Drop for StuckRequests {
    fn drop(&mut self) {
        self.release();
    }
}

/// Fault battery, "hang" (BC-3950): a request to give up a read that never returns does not hold the lane; the
/// other disk is read on every tick. The ticks run on a thread of their own, so that a held lane is a failure.
#[test]
fn a_cancel_request_that_never_returns_leaves_the_other_disk_read() {
    let mut script = Script::new(&[Disk::Hangs, Disk::Answers], SHORT, LONG);
    let _stuck = StuckRequests::of(&mut script);
    let access = script.access.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut provider = DiskHealth::with_access(Protocol::Nvme, access).unwrap();
        let ticks = [tick(&mut provider), tick(&mut provider)];
        let _ = tx.send(ticks.map(|disks| disks[1][0]));
    });
    let temperature = (Some(316.0 - 273.0), SampleFlags::NONE);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(20)),
        Ok([temperature; 2]),
        "the other disk's temperature on two ticks (a time-out: the lane is held)"
    );
}

#[test]
fn no_other_cancel_request_is_made_while_one_is_out() {
    let mut script = Script::new(&[Disk::Hangs, Disk::Answers], SHORT, LONG);
    let stuck = StuckRequests::of(&mut script);
    let mut provider = script.provider();
    for _ in 0..3 {
        tick(&mut provider);
    }
    assert_eq!(stuck.made(), 1);
}

/// A disk whose read returned while the request to give it up did not is not read again until the request
/// returns: otherwise each read could leave one more request behind.
#[test]
fn a_disk_is_read_again_only_once_its_cancel_request_has_returned() {
    let mut script = Script::new(&[Disk::Hangs, Disk::Answers], SHORT, LONG);
    let stuck = StuckRequests::of(&mut script);
    let mut provider = script.provider();
    script.release();
    let start = Instant::now();
    while !provider.disks[0]
        .pending
        .as_ref()
        .is_some_and(|p| p.thread.is_finished())
    {
        assert!(start.elapsed() < Duration::from_secs(20), "the read ends");
        std::thread::sleep(Duration::from_millis(1));
    }
    tick(&mut provider);
    let while_out = script.started(0);
    stuck.release();
    while all_source_errors(&tick(&mut provider)[0]) {
        assert!(start.elapsed() < Duration::from_secs(20), "never read");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!((while_out, script.started(0)), (1, 2));
}

/// The bound of the threads: with [`MAX_OUTSTANDING`] reads out no other is started, with one fewer it is, and
/// that many reads with a request each hold one thread per disk number probed.
#[test]
fn no_read_is_started_beyond_the_bound_of_the_reads_that_are_out() {
    let started_with = |out: usize| {
        let script = Script::new(&[Disk::Answers], LONG, LONG);
        let mut provider = described(&script, 1);
        let mut senders = Vec::new();
        for i in 0..out {
            let (tx, result) = mpsc::sync_channel(1);
            senders.push(tx);
            let mut gone = slot(&format!("Example gone {i}"), Vec::new());
            gone.pending = Some(Pending {
                result,
                thread: Arc::new(std::thread::spawn(|| {})),
                request: None,
            });
            provider.departed.push(gone);
        }
        tick(&mut provider);
        script.started(0)
    };
    assert_eq!(
        (
            started_with(MAX_OUTSTANDING - 1),
            started_with(MAX_OUTSTANDING),
            MAX_OUTSTANDING * THREADS_PER_READ
        ),
        (1, 0, 64)
    );
}

/// Fault battery, "panic": a read that panics is a source error of its disk; the other disk is read.
#[test]
fn a_read_that_panics_is_a_source_error_of_its_disk_only() {
    let script = Script::new(&[Disk::Panics, Disk::Answers], LONG, LONG);
    let mut provider = script.provider();
    let got = tick(&mut provider);
    assert!(all_source_errors(&got[0]), "{:?}", got[0]);
    assert_eq!(got[1][0].1, SampleFlags::NONE);
}

#[test]
fn nothing_is_started_once_the_budget_of_a_tick_is_used_up() {
    // Three drives that do not answer and a budget that the first one uses up (its deadline and the grace).
    let script = Script::new(
        &[Disk::Answers, Disk::Hangs, Disk::Hangs, Disk::Hangs],
        SHORT,
        SHORT + CANCEL_GRACE,
    );
    let _provider = script.provider();
    assert_eq!(
        (script.started(1), script.started(2), script.started(3)),
        (1, 0, 0)
    );
}

/// A provider that describes disks 0 to `n - 1` of `script`, without a read out.
fn described(script: &Script, n: usize) -> DiskHealth {
    DiskHealth {
        protocol: Protocol::Nvme,
        disks: (0..n)
            .map(|i| {
                slot(
                    &format!("Example NVMe {i}"),
                    (0..NVME_METRICS.len()).collect(),
                )
            })
            .collect(),
        departed: Vec::new(),
        changed: false,
        access: script.access.clone(),
    }
}

/// BC-2979: the reads of a tick and the read of a disk that arrives in it share one budget, so that the call
/// stays below the lane's hang limit. Two described disks that do not answer use it up (each read waits for
/// its deadline or what is left of the budget, and the grace that follows counts in it); the third disk, silent
/// too and found in the same tick, is described without a read.
#[test]
fn the_reads_of_a_tick_and_the_rebuild_share_one_budget() {
    let deadline = Duration::from_millis(100);
    // The first read takes the deadline and the grace (350 ms); the second what is left: the budget is used up.
    let budget = deadline + CANCEL_GRACE + deadline + CANCEL_GRACE;
    let script = Script::new(&[Disk::Hangs, Disk::Hangs, Disk::Hangs], deadline, budget);
    let mut provider = described(&script, 2);
    // Not `tick`: the set is rebuilt after the tick is written.
    provider.sample(&ctx(), &mut FrameWriter::new()).unwrap();
    assert_eq!(script.started(2), 0, "no read once the budget is used up");
    assert_eq!(provider.disks.len(), 3, "the arriving disk is described");
    assert!(provider.description_changed());
}

/// BC-2201: a disk that leaves the enumeration and comes back while its read is still out gets no second read
/// beside it; once that read returns, the disk is read again.
#[test]
fn a_disk_that_leaves_and_comes_back_while_its_read_is_out_gets_no_second_read() {
    let script = Script::new(&[Disk::Answers, Disk::Hangs], SHORT, LONG);
    let mut provider = script.provider();
    assert_eq!(script.started(1), 1, "out since the start");
    for _ in 0..3 {
        script.show(&[0]);
        provider.on_event(&RuntimeEvent::DeviceChange);
        script.show(&[0, 1]);
        provider.on_event(&RuntimeEvent::DeviceChange);
    }
    assert!(all_source_errors(&tick(&mut provider)[1]));
    assert_eq!(script.started(1), 1, "no read beside the one that is out");
    script.release();
    let start = Instant::now();
    loop {
        if !all_source_errors(&tick(&mut provider)[1]) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the query never returned"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(script.started(1), 2, "the read that was out, then one new");
}

#[test]
fn a_powered_down_tick_keeps_the_counters_of_the_read_before_it() {
    // A drive with 500 units written at its last read. Reads: 1 000 units, powered down, 3 000 units.
    let script = Script::new(&[Disk::PoweredDownOnce], LONG, LONG);
    let mut provider = DiskHealth {
        protocol: Protocol::Nvme,
        disks: vec![Slot {
            entity: key("Example NVMe 0"),
            prev: Some(NvmeCounters {
                data_units_written: 500,
                thermal_seconds: [10, 20],
            }),
            hours: None,
            back: None,
            offered: (0..NVME_METRICS.len()).collect(),
            pending: None,
        }],
        departed: Vec::new(),
        changed: false,
        access: script.access.clone(),
    };
    let first = tick(&mut provider);
    assert_eq!(
        first[0][WRITTEN],
        (Some(500.0 * 512_000.0), SampleFlags::NONE)
    );
    let down = tick(&mut provider);
    assert!(
        down[0].iter().all(|e| *e == (None, SampleFlags::NONE)),
        "not queried, no value and no flag: {:?}",
        down[0]
    );
    let up = tick(&mut provider);
    assert_eq!(
        up[0][WRITTEN],
        (Some(2_000.0 * 512_000.0), SampleFlags::NONE),
        "from the 1 000 units before the powered-down tick to 3 000"
    );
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

/// This machine: the NVMe system SSD and the SATA hard disk (UDMA CRC count at least 746, an earlier reading) answer
/// non-elevated, with values in physical ranges; the NVMe read fits its 30 s lane easily.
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

/// Item 309 (ING-11, BC-2909): a health log of zeros (power-on hours and power cycles both 0) is a source error of
/// its read, not readings of 0 % spare, 0 wear and no errors (before: stored with flag NONE); the other disk is
/// read; the next log is read, its deltas starting again (RESET), as after a failed read.
#[test]
fn a_health_log_of_zeros_is_a_source_error_and_the_other_disk_is_read() {
    let script = Script::new(&[Disk::ZeroedOnce, Disk::Answers], LONG, LONG);
    let mut provider = script.provider();
    let zeros = tick(&mut provider);
    assert!(all_source_errors(&zeros[0]), "{:?}", zeros[0]);
    assert_eq!(zeros[1][0], (Some(316.0 - 273.0), SampleFlags::NONE));
    let next = tick(&mut provider);
    assert_eq!(next[0][0], (Some(316.0 - 273.0), SampleFlags::NONE));
    assert_eq!(next[0][WRITTEN], (None, SampleFlags::RESET));
}

/// Item 309 (ING-11): a log whose power-on hours are below an earlier log's is a source error of its read; a log
/// with the same hours as the one before is a reading (the hours advance once an hour, the log is read every
/// 30 s).
#[test]
fn power_on_hours_that_went_back_make_the_read_a_source_error() {
    let script = Script::new(&[Disk::HoursBackOnce, Disk::Answers], LONG, LONG);
    let mut provider = script.provider();
    let back = tick(&mut provider);
    assert!(all_source_errors(&back[0]), "{:?}", back[0]);
    assert_eq!(back[1][0], (Some(316.0 - 273.0), SampleFlags::NONE));
    let same = tick(&mut provider);
    assert_eq!(same[0][0], (Some(316.0 - 273.0), SampleFlags::NONE));
}

/// Item 309 (ING-11, security review L3): a drive whose power-on hours stay below the count kept is refused
/// [HOURS_BACK_READS] logs in a row; the last of them takes the new count as the drive's own, with a note saying
/// why, and the next log is read. The other disk is read on every tick.
#[test]
fn a_drive_whose_hours_stay_back_is_read_again_after_three_refused_logs() {
    let script = Script::new(&[Disk::HoursBackStays, Disk::Answers], LONG, LONG);
    let mut provider = script.provider();
    for read in 1..=HOURS_BACK_READS {
        let (got, note) = tick_noted(&mut provider);
        assert!(all_source_errors(&got[0]), "log {read}: {:?}", got[0]);
        assert_eq!(got[1][0], (Some(316.0 - 273.0), SampleFlags::NONE));
        if read < HOURS_BACK_READS {
            assert_eq!(note, None, "log {read}");
        } else {
            let (reason, detail) = note.expect("a note at the last refused log");
            assert_eq!(reason, ReasonCode::Transient);
            assert!(detail.contains("went back from 1000 to 999"), "{detail}");
        }
    }
    let (after, note) = tick_noted(&mut provider);
    assert_eq!(after[0][0], (Some(316.0 - 273.0), SampleFlags::NONE));
    assert_eq!(note, None, "the reason is given once");
}

/// Six ticks of a drive scripted as `disk` beside one that answers: whether any of them read the drive, and the
/// degraded notes they left.
fn six_ticks(disk: Disk) -> (bool, Vec<(ReasonCode, String)>) {
    let script = Script::new(&[disk, Disk::Answers], LONG, LONG);
    let mut provider = script.provider();
    let mut read = false;
    let mut notes = Vec::new();
    for _ in 0..6 {
        let (got, note) = tick_noted(&mut provider);
        read |= !all_source_errors(&got[0]);
        notes.extend(note);
    }
    (read, notes)
}

/// Security review of item 309 (N5): logs whose hours went back count towards a new count only in a row; a failed
/// read between them ends the run, so back, failed, back, ... never takes the lower count. Before, three such logs
/// with failures between them reset the drive's count.
#[test]
fn refused_logs_with_failed_reads_between_them_do_not_take_the_lower_count() {
    assert_eq!(six_ticks(Disk::HoursBackBetweenFailures), (false, vec![]));
}

/// Security review of item 309 (N5): logs whose hours went back count towards a new count only when they agree
/// (the same count, or one hour more, [`HOURS_BACK_SLACK`]); 999, 500, 999, ... is garbage, not a new count, and
/// never becomes the drive's count. Before, any three such logs in a row did.
#[test]
fn refused_logs_that_disagree_do_not_take_a_lower_count() {
    assert_eq!(six_ticks(Disk::HoursBackDisagree), (false, vec![]));
}

/// Item 309 (ING-11): a drive that answers only logs of zeros does not count as answering: alone, the provider
/// does not start (Unavailable with the reason, BC-21); beside a drive that answers, it offers every series (a
/// failed read says nothing of what it offers) and writes source errors.
#[test]
fn a_drive_that_answers_only_logs_of_zeros_is_not_answering() {
    let alone = Script::new(&[Disk::Zeroed], LONG, LONG);
    match DiskHealth::with_access(Protocol::Nvme, alone.access.clone()) {
        Err(ProviderError::Unavailable { detail, .. }) => {
            assert!(
                detail.contains("power-on hours and power cycles both 0"),
                "{detail}"
            );
        }
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("a provider of a drive that answers only zeros"),
    }
    let beside = Script::new(&[Disk::Zeroed, Disk::Answers], LONG, LONG);
    let mut provider = beside.provider();
    let got = tick(&mut provider);
    assert_eq!(got[0].len(), NVME_METRICS.len(), "every series offered");
    assert!(all_source_errors(&got[0]), "{:?}", got[0]);
    assert_eq!(got[1][0], (Some(316.0 - 273.0), SampleFlags::NONE));
}

/// Item 309 (ING-11): the judge itself, on the log of the development PC's system drive and on garbage.
#[test]
fn only_a_log_of_zeros_or_with_fewer_hours_is_refused() {
    let nvme_err = |r: Reading| match r {
        Reading::Nvme(Err(e)) => Some(e),
        _ => None,
    };
    let log = |hours: u64, cycles: u64| {
        Reading::Nvme(Ok(NvmeHealth {
            power_on_hours: hours,
            power_cycles: cycles,
            ..health()
        }))
    };
    assert_eq!(nvme_err(judged(log(0, 0), None)), Some(ZEROED_LOG));
    assert_eq!(nvme_err(judged(log(0, 1), None)), None, "a new drive");
    assert_eq!(nvme_err(judged(log(5, 0), None)), None);
    assert_eq!(nvme_err(judged(log(999, 5), Some(1000))), Some(HOURS_BACK));
    assert_eq!(nvme_err(judged(log(1000, 5), Some(1000))), None);
    assert_eq!(nvme_err(judged(log(u64::MAX, 5), Some(1000))), None);
    assert!(matches!(
        judged(Reading::SpunDown, Some(1000)),
        Reading::SpunDown
    ));
}
