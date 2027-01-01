//! Day-0 advice on scrubbed inventory fixtures (advisor.md §9): golden outputs for this machine (generalised),
//! a clean machine and edge cases, plus the properties "a rule never fires without its evidence" and "the
//! output does not depend on the order of the inputs".
//!
//! Fixtures: `tests/fixtures/advice/*.txt` (`key = value` lines as the collector writes them; `#` comments
//! say how each was produced). Telemetry, change events and System-log events are built here from plain
//! values, each scenario stating why.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Fixture times are small constants, far from overflow.
#![allow(clippy::arithmetic_side_effects)]

use perfy_analyze::advice::cause::EpisodeStats;
use perfy_analyze::advice::date::Date;
use perfy_analyze::advice::health::{DriveHealth, HealthReading};
use perfy_analyze::advice::inputs::{
    AC_WINDOW_ENTITY, AcPower, CommitDetail, CounterSpan, DiskProtocol, DiskSummary, DriveDay,
    DriveWrites, EpisodeDays, IgpuUse, LatestFill, LinkKind, LogDay, MemorySummary, NetworkSummary,
    NotRead, POWER_STATE_ENTITY, PowerLimitSummary, SocVoltageSummary, SystemEvent, SystemLog,
    WorkloadUse,
};
use perfy_analyze::advice::power_settings::{PowerReading, PowerState};
use perfy_analyze::advice::system_volume::DriveFree;
use perfy_analyze::advice::wired_link::WiredLink;
use perfy_analyze::advice::{
    Advice, ChangeEvent, Check, CpuTelemetry, Inputs, NO_STEP_NOTE, PlatformFacts, RuleId,
    Severity, Source, State, Telemetry, evaluate, evaluate_with,
};
use perfy_analyze::workload::Workload;
use perfy_model::inventory::{Item, Snapshot};
use perfy_model::time::Timestamp;
use perfy_testkit::rng::Rng;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;
const GB: u64 = 1_000_000_000;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn ts(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

/// The System log read over the 30 days before NOW, without an event (G-01).
fn quiet_log() -> SystemLog {
    SystemLog::of_events(ts(30), ts(0), &[])
}

fn items_of(text: &str) -> Vec<Item> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (k, v) = l.split_once(" = ").expect("key = value");
            Item::new(k, v).expect("valid inventory item")
        })
        .collect()
}

fn fixture(name: &str) -> Snapshot {
    let path = dir().join("fixtures/advice").join(format!("{name}.txt"));
    let text = std::fs::read_to_string(&path).expect("fixture");
    Snapshot::new(ts(0), items_of(&text)).expect("snapshot")
}

fn run(
    inventory: Option<&Snapshot>,
    changes: &[ChangeEvent],
    telemetry: &Telemetry,
    facts: &PlatformFacts,
) -> Advice {
    evaluate(&Inputs {
        now: ts(0),
        inventory,
        changes,
        telemetry,
        facts,
    })
}

/// Compares with the golden file, and checks the writing rules of advisor.md §12.7 on every item text of the
/// scenario: no classifier code, rule id, formula or planning marker.
fn golden(name: &str, advice: &Advice) {
    assert_eq!(advice.wording_problems(), Vec::<String>::new(), "{name}");
    // ADVICE-ACTION: no item asks for action and gives nothing to do.
    assert_eq!(advice.without_step(), Vec::<String>::new(), "{name}");
    // Writing rule d (#42): every concluded item says how sure Perfy is and why, as its summary's last sentence.
    assert_eq!(advice.without_certainty(), Vec::<String>::new(), "{name}");
    for item in advice.items() {
        let sentence = item.certainty();
        assert_eq!(
            sentence
                .as_deref()
                .is_some_and(|s| item.summary.ends_with(s)),
            item.concludes(),
            "{name}: {}",
            item.summary
        );
        assert!(
            item.summary.matches("Confidence ").count() <= 1,
            "{name}: {}",
            item.summary
        );
        // Item 410 (BC-3148): every ceiling says what kind of figure it gives.
        if let Some(c) = item.ceiling.as_deref() {
            assert!(names_its_kind(c), "{name}: {}: {c}", item.name());
        }
    }
    perfy_testkit::golden::assert_text(
        &dir().join(format!("golden/advice-{name}.txt")),
        &advice.render(),
    );
}

fn state(advice: &Advice, rule: RuleId) -> State {
    advice
        .item(rule, Check::DayZero)
        .map(|i| i.state)
        .expect("every day-0 rule gives an item")
}

/// A week of memory data with the commit peak of advisor.md §3 D4 (81.94 of 82.25 GB, available ≥ 18.9 GB), shaped
/// like the development PC's week of the advice review (section 3a, 245): 80 episodes on 6 days, the three largest
/// on 2026-11-08 16:23, 2026-11-09 20:35 and 2026-11-12 11:43 UTC (moved into this fixture's week), all while gaming,
/// with the game holding most private bytes and Windows enlarging its page file twice, up to 92 GiB.
fn commit_pressure() -> MemorySummary {
    let at = |days_ago: i64, h: i64, m: i64| {
        Timestamp::from_secs(NOW - days_ago * DAY + h * 3600 + m * 60)
    };
    let mut episodes = EpisodeStats::default();
    for (start, seconds) in [(at(4, 4, 23), 21), (at(3, 8, 35), 77), (at(1, -1, 43), 22)] {
        episodes.push(start, seconds);
    }
    for n in 0..77 {
        episodes.push(at(n % 6, 2, n), 8);
    }
    let detail = CommitDetail {
        high_days: (0..6).map(|n| (Date::of(ts(n)), 900)).collect(),
        episodes,
        holders: vec![
            ("game.exe".to_owned(), 0.71 * 5400.0),
            ("Discord.exe".to_owned(), 0.05 * 5400.0),
        ],
        holder_seconds: 5400,
        labels: vec![(Some(Workload::Game), 5400)],
        limit_growths: 2,
        limit_high_max_bytes: 92 * (1 << 30),
        ..CommitDetail::default()
    };
    MemorySummary {
        from: ts(7),
        to: ts(0),
        seconds: 7 * DAY as u64,
        ram_bytes: 66_090_000_000,
        commit_peak_bytes: 81_940_000_000,
        commit_limit_at_peak_bytes: 82_250_000_000,
        commit_high_seconds: 5_400,
        commit_high_not_checked: 0,
        peak_days: 1,
        peak_days_not_checked: 0,
        peak_seconds_unreadable: 0,
        peak_holder: None,
        stress: None,
        available_min_bytes: Some(18_900_000_000),
        physical_pressure_seconds: 0,
        pagefile_usage_peak: Some(0.03),
        detail,
    }
}

fn smr_hdd(first: u64, last: u64) -> DiskSummary {
    DiskSummary {
        model: "WDC WD60EZAZ-00SF3B0".to_owned(),
        protocol: DiskProtocol::Ata,
        crc_errors: Some(CounterSpan {
            first,
            first_at: ts(7),
            last,
            last_at: ts(0),
            rises: if last > first { 2 } else { 0 },
            last_rise_at: (last > first).then(|| ts(0)),
        }),
    }
}

fn nvme() -> DiskSummary {
    DiskSummary {
        model: "WD_BLACK SN850X 2000GB".to_owned(),
        protocol: DiskProtocol::Nvme,
        crc_errors: None,
    }
}

fn network(primary: LinkKind, degraded: u32, wan: u32) -> NetworkSummary {
    NetworkSummary {
        from: ts(7),
        to: ts(0),
        primary,
        wifi_rssi_median_dbm: (primary == LinkKind::WiFi).then_some(-58),
        wifi_degraded_episodes: Some(degraded),
        wan_bound_episodes: Some(wan),
        // 248: each weak-link episode 90 s long, one per day.
        wifi_degraded_days: Some(EpisodeDays::of((0..i64::from(degraded)).map(|d| {
            let start = ts(d);
            (
                start,
                Timestamp::from_micros(start.micros().saturating_add(90_000_000)),
            )
        }))),
        episodes_window: Some((ts(30), ts(0))),
    }
}

/// This machine's telemetry as described in advisor.md §3: commit-only pressure, the SMR disk with a CRC count
/// of 746 that did not move, Wi-Fi primary without degraded episodes; the System log is not read yet.
fn this_machine_telemetry() -> Telemetry {
    Telemetry {
        soc_voltage: Some(SocVoltageSummary {
            from: ts(30),
            to: ts(0),
            seconds: 2_500_000,
            peak_volts: 1.03,
            peak_at: ts(12),
            recent_peak_volts: Some(1.01),
            sustained_minutes: 0,
        }),
        memory: Some(commit_pressure()),
        disks: vec![smr_hdd(746, 746), nvme()],
        drive_writes: Vec::new(),
        network: Some(network(LinkKind::WiFi, 0, 0)),
        system_log: None,
        workload_use: Some(labelled_month()),
        ..Telemetry::default()
    }
}

#[test]
fn this_machine_gets_bios_expo_and_path_advice_but_not_re_size_bar_nor_a_page_file_change() {
    let a = run(
        Some(&fixture("this-machine")),
        &[],
        &this_machine_telemetry(),
        &PlatformFacts::builtin(),
    );
    let states: Vec<State> = RuleId::ALL.iter().map(|r| state(&a, *r)).collect();
    assert_eq!(
        states,
        [
            State::Advised,                  // D1 BIOS 2025-02-14, microcode below the fix
            State::Advised,                  // D2 4800 MT/s, kit rated 6000 MT/s EXPO
            State::Ok,                       // D3 16 GiB BAR on the discrete GPU
            State::Ok, // D4 245: Windows enlarged its page file, nothing failed (information)
            State::Ok, // D5 X3D configuration in place
            State::Watching { until: None }, // D6 SMR disk, stable CRC count
            State::Ok, // D7 Wi-Fi without degraded episodes
            State::Advised, // D8 one folder writable by Authenticated Users
            State::Ok, // D9 dual channel in DIMMA2 and DIMMB2
            State::InsufficientEvidence, // D10 the capture predates system.manufacturer
            State::InsufficientEvidence, // D11 no stored write rates in this summary
            State::InsufficientEvidence, // D12 2.0 GiB reserved, the integrated GPU's use not passed
            State::NotApplicable,        // D13 one core type
            State::NotApplicable,        // D14 not an Intel processor
            State::InsufficientEvidence, // D15 the System log not passed
            State::InsufficientEvidence, // D16 no drive health readings in this summary
            State::InsufficientEvidence, // D17 the capture predates disk.<i>.system
            State::Ok,                   // D18 the Balanced plan, the power readings not passed
            State::NotApplicable,        // D19 Wi-Fi only
        ]
    );
    golden("this-machine", &a);
}

/// SOC-ALERT: the D2 SoC voltage item on this machine's inventory, with a peak above the limit that is still
/// current, and with the same peak back within the limit over the last day (BC-590).
#[test]
fn a_soc_voltage_peak_above_the_limit_is_an_alert_until_the_last_day_shows_it_back() {
    let soc = |recent: Option<f64>| Telemetry {
        soc_voltage: Some(SocVoltageSummary {
            from: ts(30),
            to: ts(0),
            seconds: 2_500_000,
            peak_volts: 1.38,
            peak_at: ts(4),
            recent_peak_volts: recent,
            sustained_minutes: 2,
        }),
        ..Telemetry::default()
    };
    let inv = fixture("this-machine-collector");
    let facts = PlatformFacts::builtin();
    let item = |t: &Telemetry| {
        run(Some(&inv), &[], t, &facts)
            .item(RuleId::D2, Check::SocVoltage)
            .cloned()
    };
    let alert = item(&soc(Some(1.37))).expect("an alert card");
    assert_eq!(
        (alert.state, alert.severity),
        (State::Alert, Severity::Warning)
    );
    assert_eq!(alert.name(), "D2 SoC voltage");
    let back = item(&soc(Some(1.05))).expect("an information card");
    assert_eq!((back.state, back.severity), (State::Ok, Severity::Info));
    assert!(back.actions.is_empty());
    // The two cards alone, as the goldens.
    for (name, item) in [("soc-voltage-alert", alert), ("soc-voltage-back", back)] {
        golden(name, &Advice::new(Date::of(ts(0)), None, vec![item]));
    }
}

#[test]
fn the_m2b_collector_keys_alone_leave_d1_d2_and_d5_without_evidence() {
    let a = run(
        Some(&fixture("this-machine-m2b")),
        &[],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    for rule in [
        RuleId::D1,
        RuleId::D2,
        RuleId::D4,
        RuleId::D5,
        RuleId::D6,
        RuleId::D7,
    ] {
        assert_eq!(state(&a, rule), State::InsufficientEvidence, "{rule:?}");
    }
    assert_eq!(state(&a, RuleId::D3), State::Ok);
    assert_eq!(
        state(&a, RuleId::D8),
        State::Advised,
        "one folder, not the service-SID one"
    );
    golden("this-machine-m2b", &a);
}

#[test]
fn the_collector_keys_give_d1_d2_and_d3_their_inputs_and_leave_d5_waiting_for_game_mode() {
    let a = run(
        Some(&fixture("this-machine-collector")),
        &[],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    assert_eq!(state(&a, RuleId::D1), State::Advised, "BIOS and microcode");
    assert_eq!(state(&a, RuleId::D2), State::Advised, "4800 of 6000 MT/s");
    assert_eq!(state(&a, RuleId::D3), State::Ok);
    let d3 = a.item(RuleId::D3, Check::DayZero).expect("D3");
    assert_eq!(
        d3.confidence,
        Some(perfy_analyze::label::ConfidenceClass::High),
        "gpu.<i>.kind replaces the VRAM inference"
    );
    let d5 = a.item(RuleId::D5, Check::DayZero).expect("D5");
    assert_eq!(d5.state, State::InsufficientEvidence);
    assert_eq!(
        d5.missing,
        ["inventory game_mode"],
        "only the agent's fact is missing"
    );
    golden("this-machine-collector", &a);
}

#[test]
fn a_clean_machine_gets_no_advice() {
    let telemetry = Telemetry {
        soc_voltage: None,
        memory: Some(MemorySummary {
            commit_peak_bytes: 40 * GB,
            commit_high_seconds: 0,
            detail: CommitDetail::default(),
            ..commit_pressure()
        }),
        disks: vec![nvme()],
        drive_writes: Vec::new(),
        network: Some(network(LinkKind::Ethernet, 0, 0)),
        system_log: Some(quiet_log()),
        workload_use: None,
        ..Telemetry::default()
    };
    let a = run(
        Some(&fixture("clean")),
        &[],
        &telemetry,
        &PlatformFacts::builtin(),
    );
    assert!(a.items().iter().all(|i| !i.state.fires()), "{}", a.render());
    golden("clean", &a);
}

/// SSD-FILL: the clean machine with an NVMe drive on C: that filled from 60 % to 85 % while its long writes fell
/// from 480 to 120 MB/s, and a hard disk on D: whose writes fell too (left out).
#[test]
fn a_filled_ssd_that_writes_slower_gets_the_fill_level_advice_and_the_hard_disk_is_left_out() {
    let mut items = fixture("clean").items().to_vec();
    for (k, v) in [
        ("disk.count", "2"),
        ("disk.0.model", "WD_BLACK SN850X 2000GB"),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "C:"),
        ("disk.0.system", "yes"),
        ("disk.1.model", "WDC WD60EZAZ-00SF3B0"),
        ("disk.1.class", "hdd"),
        ("disk.1.volumes", "D:"),
    ] {
        items.retain(|i| i.key != k);
        items.push(Item::new(k, v).expect("valid inventory item"));
    }
    let inventory = Snapshot::new(ts(0), items).expect("snapshot");
    let day = |n: i64, fill: f64, minutes: usize, mb_s: f64| DriveDay {
        day: Timestamp::from_secs((NOW - n * DAY).div_euclid(DAY) * DAY),
        fill: Some(fill),
        long_write_rates: vec![mb_s * 1e6; minutes],
    };
    let mut ssd: Vec<DriveDay> = (0..10)
        .map(|n| day(20 - n, 0.60 + 0.004 * n as f64, 3, 480.0))
        .collect();
    for (n, fill) in [(4, 0.80), (3, 0.82), (2, 0.84), (1, 0.85)] {
        ssd.push(day(n, fill, 4, 120.0));
    }
    let hdd: Vec<DriveDay> = ssd
        .iter()
        .map(|d| DriveDay {
            long_write_rates: d.long_write_rates.iter().map(|r| r / 3.0).collect(),
            ..d.clone()
        })
        .collect();
    let telemetry = Telemetry {
        disks: vec![nvme(), smr_hdd(0, 0)],
        drive_writes: vec![
            DriveWrites {
                model: "WDC WD60EZAZ-00SF3B0".to_owned(),
                days: hdd,
                latest_fill: None,
                not_read: Vec::new(),
            },
            DriveWrites {
                model: "WD_BLACK SN850X 2000GB".to_owned(),
                days: ssd,
                latest_fill: Some(LatestFill {
                    at: Timestamp::from_secs(NOW - 3600),
                    fill: 0.85,
                }),
                not_read: Vec::new(),
            },
        ],
        ..Telemetry::default()
    };
    let a = run(Some(&inventory), &[], &telemetry, &PlatformFacts::builtin());
    assert_eq!(state(&a, RuleId::D11), State::Advised);
    // Item 410: the Windows drive's fill is information, and its note points to the step above instead of repeating
    // a way to free space.
    let d17 = a.item(RuleId::D17, Check::DayZero).expect("D17");
    assert_eq!(d17.state, State::Ok);
    assert_eq!(
        d17.notes,
        ["SSD fill level advises freeing space on this drive."]
    );
    golden("ssd-fill", &a);
}

/// Item 410: the setup checks D16 to D19 on the clean machine with a hard disk whose reallocated sectors rose twice,
/// an NVMe drive below its spare threshold, Energy saver on (no battery), the Windows drive 93 % full and a wired
/// link at 100 Mbit/s of an adapter whose highest speed the inventory does not record.
#[test]
fn a_failing_drive_energy_saver_and_a_slow_wired_link_get_the_new_setup_checks() {
    let mut items = fixture("clean").items().to_vec();
    for (k, v) in [
        ("disk.count", "2"),
        ("disk.0.model", "WD_BLACK SN850X 2000GB"),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "C:"),
        ("disk.0.system", "yes"),
        ("disk.1.model", "WDC WD60EZAZ-00SF3B0"),
        ("disk.1.class", "hdd"),
        ("disk.1.volumes", "D:"),
    ] {
        items.retain(|i| i.key != k);
        items.push(Item::new(k, v).expect("valid inventory item"));
    }
    let inventory = Snapshot::new(ts(0), items).expect("snapshot");
    let span = |first: u64, last: u64, rises: u32| CounterSpan {
        first,
        first_at: ts(20),
        last,
        last_at: ts(0),
        rises,
        last_rise_at: (rises > 0).then(|| ts(2)),
    };
    let reading = |value: f64| HealthReading { at: ts(0), value };
    let mut hdd = DriveHealth::new("WDC WD60EZAZ-00SF3B0", DiskProtocol::Ata);
    hdd.reallocated = Some(span(8, 24, 2));
    hdd.pending = Some(span(0, 0, 0));
    hdd.uncorrectable = Some(span(0, 0, 0));
    let mut ssd = DriveHealth::new("WD_BLACK SN850X 2000GB", DiskProtocol::Nvme);
    ssd.media_errors = Some(span(0, 0, 0));
    ssd.critical_warning = Some(reading(1.0));
    ssd.spare = Some(reading(0.08));
    ssd.wear = Some(reading(0.41));
    let telemetry = Telemetry {
        disks: vec![nvme(), smr_hdd(0, 0)],
        drive_writes: vec![DriveWrites {
            model: "WD_BLACK SN850X 2000GB".to_owned(),
            days: Vec::new(),
            latest_fill: Some(LatestFill {
                at: Timestamp::from_secs(NOW - 600),
                fill: 0.93,
            }),
            not_read: Vec::new(),
        }],
        network: Some(network(LinkKind::Other, 0, 0)),
        drive_health: vec![hdd, ssd],
        power_state: Some(PowerState {
            saver: Some(PowerReading {
                at: Timestamp::from_secs(NOW - 60),
                value: 1.0,
            }),
            mode: Some(PowerReading {
                at: Timestamp::from_secs(NOW - 60),
                value: 0.0,
            }),
            ac: None,
            battery: false,
        }),
        wired_links: vec![WiredLink {
            at: Timestamp::from_secs(NOW - 60),
            bits: 100e6,
            max_bits: None,
            ethernet: None,
        }],
        ..Telemetry::default()
    };
    let a = run(Some(&inventory), &[], &telemetry, &PlatformFacts::builtin());
    assert_eq!(state(&a, RuleId::D16), State::Advised);
    assert_eq!(state(&a, RuleId::D17), State::Ok);
    assert_eq!(state(&a, RuleId::D18), State::Advised);
    assert_eq!(state(&a, RuleId::D19), State::Ok);
    golden("new-setup-checks", &a);
}

/// Item 419: with the inputs recorded, the Windows drive with 5.2 GB free is advised (a feature update can need
/// 11 GB, as Microsoft gives it) and a wired adapter that supports up to 2.5 Gbit/s linked at 100 Mbit/s is advised
/// with the cable and port steps; a Wi-Fi link is the primary one. The inventory holds the disk only (generic names),
/// so the other checks lack their inputs.
#[test]
fn the_free_space_and_the_adapters_highest_speed_give_the_advised_checks() {
    let items = [
        ("disk.count", "1"),
        ("disk.0.model", "Fixture NVMe 2TB"),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "C:"),
        ("disk.0.system", "yes"),
    ]
    .iter()
    .map(|(k, v)| Item::new(k, v).expect("valid inventory item"))
    .collect();
    let inventory = Snapshot::new(ts(0), items).expect("snapshot");
    let telemetry = Telemetry {
        network: Some(network(LinkKind::WiFi, 0, 0)),
        workload_use: Some(labelled_month()),
        drive_free: vec![DriveFree {
            model: "Fixture NVMe 2TB".to_owned(),
            at: Timestamp::from_secs(NOW - 120),
            bytes: 5.2e9,
        }],
        wired_links: vec![WiredLink {
            at: Timestamp::from_secs(NOW - 60),
            bits: 100e6,
            max_bits: Some(2.5e9),
            ethernet: Some(true),
        }],
        ..Telemetry::default()
    };
    let a = run(Some(&inventory), &[], &telemetry, &PlatformFacts::builtin());
    assert_eq!(state(&a, RuleId::D17), State::Advised);
    assert_eq!(state(&a, RuleId::D19), State::Advised);
    golden("free-space-and-link-speed", &a);
}

#[test]
fn no_inputs_give_insufficient_evidence_everywhere() {
    let a = run(None, &[], &Telemetry::default(), &PlatformFacts::none());
    assert!(
        a.items()
            .iter()
            .all(|i| i.state == State::InsufficientEvidence && !i.missing.is_empty())
    );
    golden("empty", &a);
}

#[test]
fn edge_re_size_bar_off_with_an_unknown_part_and_a_rising_crc_count() {
    // Rising CRC count on the HDD, Wi-Fi with 4 degraded episodes.
    let telemetry = Telemetry {
        soc_voltage: None,
        memory: None,
        disks: vec![smr_hdd(746, 751)],
        drive_writes: Vec::new(),
        network: Some(network(LinkKind::WiFi, 4, 0)),
        system_log: None,
        workload_use: Some(labelled_month()),
        ..Telemetry::default()
    };
    let a = run(
        Some(&fixture("edge-rebar-off")),
        &[],
        &telemetry,
        &PlatformFacts::builtin(),
    );
    assert_eq!(
        state(&a, RuleId::D2),
        State::InsufficientEvidence,
        "OEM part"
    );
    assert_eq!(state(&a, RuleId::D3), State::Advised);
    assert_eq!(state(&a, RuleId::D5), State::NotApplicable);
    assert_eq!(
        state(&a, RuleId::D9),
        State::InsufficientEvidence,
        "DIMM 0 and BANK 0 name no channel"
    );
    assert_eq!(state(&a, RuleId::D6), State::Advised);
    assert_eq!(state(&a, RuleId::D7), State::Advised);
    assert_eq!(
        state(&a, RuleId::D8),
        State::Advised,
        "a missing folder Authenticated Users can create; the unreadable one is noted"
    );
    golden("edge-rebar-off", &a);
}

#[test]
fn edge_four_dimms_get_no_expo_advice_and_a_wrong_power_plan_does() {
    // Physical pressure next to commit pressure; the Wi-Fi limit is the Internet access.
    let telemetry = Telemetry {
        soc_voltage: None,
        memory: Some(MemorySummary {
            physical_pressure_seconds: 900,
            detail: CommitDetail {
                low_available_days: vec![(Date::of(ts(2)), 450), (Date::of(ts(1)), 450)],
                low_available: EpisodeStats::of(&[(ts(2), 450), (ts(1), 450)]),
                ..commit_pressure().detail
            },
            ..commit_pressure()
        }),
        disks: Vec::new(),
        drive_writes: Vec::new(),
        network: Some(network(LinkKind::WiFi, 0, 6)),
        system_log: None,
        workload_use: Some(labelled_month()),
        ..Telemetry::default()
    };
    let a = run(
        Some(&fixture("edge-four-dimms")),
        &[],
        &telemetry,
        &PlatformFacts::builtin(),
    );
    assert_eq!(
        state(&a, RuleId::D2),
        State::Ok,
        "3600 MT/s is the official speed with two DIMMs per channel"
    );
    assert_eq!(state(&a, RuleId::D5), State::Advised);
    assert_eq!(state(&a, RuleId::D7), State::Ok);
    assert_eq!(state(&a, RuleId::D9), State::Ok, "two modules per channel");
    golden("edge-four-dimms", &a);
}

#[test]
fn edge_two_modules_on_one_channel_get_a_slot_warning() {
    let a = run(
        Some(&fixture("edge-single-channel")),
        &[],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    let d9 = a.item(RuleId::D9, Check::DayZero).expect("D9");
    assert_eq!(d9.state, State::Advised);
    assert_eq!(d9.severity, perfy_analyze::advice::Severity::Warning);
    // 250: the board manual first, then the move.
    assert!(
        d9.actions
            .get(1)
            .is_some_and(|x| x.contains("DIMMA2 and DIMMB2")),
        "the slots to use"
    );
    // Item 387 (BC-3110): two modules on channel A are two per channel: D2 compares with the CPU's official speed for
    // two per channel (it took the one-per-channel 5600 MT/s from the count of modules and advised the profile).
    let d2 = a.item(RuleId::D2, Check::DayZero).expect("D2");
    assert!(
        d2.evidence.iter().any(|e| e
            .value
            .starts_with("3600 MT/s with 2 modules, both on one channel")),
        "{:?}",
        d2.evidence
    );
    assert_ne!(d2.state, State::Advised, "{}", d2.summary);
    golden("edge-single-channel", &a);
}

/// BC-590: a D5 change whose setting is back to the good value is resolved information on the one X3D
/// configuration card, not a 7-day warning on a second card; a Warning stays only while the value is still bad.
#[test]
fn a_resolved_x3d_change_is_information_on_the_configuration_card() {
    let c = |days, old: &str, new: &str| ChangeEvent {
        at: ts(days),
        key: "x3d.service".to_owned(),
        old: Some(old.to_owned()),
        new: Some(new.to_owned()),
    };
    let changes = [c(2, "running", "stopped"), c(1, "stopped", "running")];
    let a = run(
        Some(&fixture("this-machine")),
        &changes,
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    let d5: Vec<_> = a.items().iter().filter(|i| i.rule == RuleId::D5).collect();
    assert_eq!(d5.len(), 1, "one X3D card, the change history inside");
    assert_eq!(d5[0].state, State::Ok);
    assert_eq!(d5[0].severity, Severity::Info);
    let note = d5[0]
        .notes
        .iter()
        .find(|n| n.contains("V-Cache service was stopped"))
        .expect("the change is told in the card");
    assert!(note.contains("2026-10-02 12:00 UTC"), "{note}");
    assert!(note.ends_with("is running again; nothing to do."), "{note}");

    // Still stopped: the card is a Warning that tells the change.
    let snapshot = {
        let mut items = items_of(
            &std::fs::read_to_string(dir().join("fixtures/advice/this-machine.txt"))
                .expect("fixture"),
        );
        items.retain(|i| i.key != "x3d.service");
        items.push(Item::new("x3d.service", "stopped").expect("item"));
        Snapshot::new(ts(0), items).expect("snapshot")
    };
    let a = run(
        Some(&snapshot),
        &changes[..1],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    let d5: Vec<_> = a.items().iter().filter(|i| i.rule == RuleId::D5).collect();
    assert_eq!(d5.len(), 1);
    // 250: community guidance: Info, not Warning.
    assert_eq!(d5[0].severity, Severity::Info);
    assert!(
        d5[0]
            .notes
            .iter()
            .any(|n| n.ends_with("is still not running."))
    );
}

/// EXPO enabled 12 days ago, a WHEA error 8 days ago, the BIOS flashed yesterday (BAR and EXPO reset), Game
/// Mode turned off 2 days ago.
fn flash_history() -> Vec<ChangeEvent> {
    let c = |days, key: &str, old: &str, new: &str| ChangeEvent {
        at: ts(days),
        key: key.to_owned(),
        old: Some(old.to_owned()),
        new: Some(new.to_owned()),
    };
    vec![
        c(12, "memory.0.configured_speed", "4800 MT/s", "6000 MT/s"),
        c(12, "memory.1.configured_speed", "4800 MT/s", "6000 MT/s"),
        c(2, "game_mode", "on", "off"),
        c(1, "bios.date", "2025-02-14", "2026-09-03"),
        c(1, "bios.version", "1.A50", "1.A93"),
        c(1, "cpu.microcode", "0x0B404027", "0x0B404035"),
        c(1, "gpu.1.bar_max", "16 GiB", "256 MiB"),
        c(1, "gpu.1.resizable_bar", "on", "off"),
        c(1, "memory.0.configured_speed", "6000 MT/s", "4800 MT/s"),
        c(1, "memory.1.configured_speed", "6000 MT/s", "4800 MT/s"),
    ]
}

#[test]
fn after_a_bios_flash_the_resets_and_the_watch_raise_alerts() {
    let telemetry = Telemetry {
        system_log: Some(SystemLog::of_events(
            ts(30),
            ts(0),
            &[(ts(8), SystemEvent::CorrectedHardwareError)],
        )),
        ..this_machine_telemetry()
    };
    let a = run(
        Some(&fixture("after-bios-flash")),
        &flash_history(),
        &telemetry,
        &PlatformFacts::builtin(),
    );
    let alerts: Vec<String> = a
        .items()
        .iter()
        .filter(|i| i.state == State::Alert)
        .map(|i| i.name())
        .collect();
    assert_eq!(alerts, ["D1 post-BIOS checks", "D2 stability watch"]);
    // 250 (AR-10): the flashed BIOS is newer than the newest release in the facts: a stale fact, never "current".
    assert_eq!(
        state(&a, RuleId::D1),
        State::InsufficientEvidence,
        "the BIOS fact is stale"
    );
    assert_eq!(state(&a, RuleId::D3), State::Advised);
    golden("after-bios-flash", &a);
}

/// The inventory history of #85 (live audit LE-03): the BIOS flashed 5 days ago with both GPUs listed
/// (the integrated 1002:13C0 at `gpu.0`, the discrete 1002:7550 at `gpu.1` with Resizable BAR on), then the
/// integrated GPU turned off 2 days ago, so the discrete GPU moved to `gpu.0`. The change lines are the stored ones
/// of that day.
fn igpu_off_history() -> Vec<ChangeEvent> {
    let c = |days, key: &str, old: Option<&str>, new: Option<&str>| ChangeEvent {
        at: ts(days),
        key: key.to_owned(),
        old: old.map(str::to_owned),
        new: new.map(str::to_owned),
    };
    vec![
        c(5, "bios.date", Some("2025-02-14"), Some("2026-09-03")),
        c(5, "bios.version", Some("1.A50"), Some("1.A93")),
        c(5, "cpu.microcode", Some("0x0B404027"), Some("0x0B404035")),
        c(2, "gpu.0.bar_max", Some("256 MiB"), Some("16 GiB")),
        c(2, "gpu.0.device", Some("1002:13C0"), Some("1002:7550")),
        c(2, "gpu.0.kind", Some("integrated"), Some("discrete")),
        c(
            2,
            "gpu.0.name",
            Some("AMD Radeon(TM) Graphics"),
            Some("AMD Radeon RX 9070"),
        ),
        c(2, "gpu.0.resizable_bar", Some("off"), Some("on")),
        c(2, "gpu.0.vram", Some("2021.8 MiB"), Some("16188.5 MiB")),
        c(2, "gpu.1.bar_max", Some("16 GiB"), None),
        c(2, "gpu.1.device", Some("1002:7550"), None),
        c(2, "gpu.1.kind", Some("discrete"), None),
        c(2, "gpu.1.name", Some("AMD Radeon RX 9070"), None),
        c(2, "gpu.1.resizable_bar", Some("on"), None),
        c(2, "gpu.1.vram", Some("16188.5 MiB"), None),
        c(2, "gpu.count", Some("2"), Some("1")),
    ]
}

/// LE-03 regression (#85, BC-04): the post-BIOS check compares the discrete GPU with itself across its move, so it
/// raises no "Resizable BAR is off again", and D3 does not cite the move as a change of the BAR.
#[test]
fn after_the_integrated_gpu_is_turned_off_no_setting_reads_as_regressed() {
    let a = run(
        Some(&fixture("after-bios-igpu-off")),
        &igpu_off_history(),
        &this_machine_telemetry(),
        &PlatformFacts::builtin(),
    );
    let post = a.item(RuleId::D1, Check::PostBios).expect("a BIOS change");
    // 250: the integrated GPU that is gone is a candidate regression (medium confidence), named by the earlier
    // snapshot's name (LV-08); no Resizable BAR regression is read from the move. D-03: information with its step.
    assert_eq!(post.state, State::Ok, "{:?}", post.actions);
    assert!(
        post.actions.iter().all(|x| !x.contains("Resizable BAR"))
            && post.actions.iter().any(|x| {
                x.starts_with(
                    "The integrated graphics (AMD Radeon(TM) Graphics) are no longer listed",
                )
            }),
        "{:?}",
        post.actions
    );
    assert_eq!(state(&a, RuleId::D3), State::Ok);
    let d3 = a.item(RuleId::D3, Check::DayZero).expect("D3");
    assert!(
        !d3.evidence
            .iter()
            .any(|e| matches!(e.source, Source::Change { .. }))
    );
    golden("after-bios-igpu-off", &a);
}

/// PG-10: "Smart Access Memory" is AMD's name for Resizable BAR with an AMD processor and an AMD graphics card. An AMD
/// processor with an NVIDIA card (edge-rebar-off) reads "Resizable BAR" in D3's title and summary and in D1's flash
/// step that points to it, as does an AMD processor whose GPU has no device id; this machine (AMD and AMD) keeps it.
#[test]
fn smart_access_memory_is_named_only_with_an_amd_processor_and_an_amd_card() {
    let texts = |a: &Advice| -> String {
        a.items()
            .iter()
            .flat_map(|i| i.user_texts())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let d3_title = |a: &Advice| a.item(RuleId::D3, Check::DayZero).map(|i| i.title());
    let nvidia = run(
        Some(&fixture("edge-rebar-off")),
        &[],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    assert_eq!(d3_title(&nvidia), Some("Resizable BAR"));
    assert_eq!(state(&nvidia, RuleId::D3), State::Advised);
    assert!(
        !texts(&nvidia).contains("Smart Access Memory"),
        "{}",
        texts(&nvidia)
    );
    assert!(
        nvidia.item(RuleId::D1, Check::DayZero).is_some_and(|i| i
            .actions
            .iter()
            .any(|s| s.contains("Re-Size BAR (see Resizable BAR)"))),
        "{}",
        texts(&nvidia)
    );
    let amd = run(
        Some(&fixture("this-machine")),
        &[],
        &this_machine_telemetry(),
        &PlatformFacts::builtin(),
    );
    assert_eq!(d3_title(&amd), Some("Smart Access Memory (Resizable BAR)"));
    assert!(texts(&amd).contains("Re-Size BAR (see Smart Access Memory)"));
    let unknown_card = cpu_items("cpu-ryzen-7-7700x");
    assert_eq!(d3_title(&unknown_card), Some("Resizable BAR"));
}

/// N4-ANL-02 (review probe P3, BC-1504): the primary GPU is ranked among every GPU, discrete first, then by VRAM,
/// whether or not it has a device id (the collector writes none when the card's PnP key or its VEN/DEV ids cannot be
/// read). With an AMD processor, an AMD integrated GPU with its device id and a discrete card without one, the
/// primary GPU is the discrete card, whose vendor is unknown: D3 and the texts that point to it read "Resizable
/// BAR", not AMD's "Smart Access Memory" taken from the integrated GPU.
#[test]
fn a_discrete_card_without_a_device_id_stays_the_primary_gpu() {
    use perfy_analyze::advice::rules::{Inv, primary_gpu_device};
    let inventory = Snapshot::new(
        ts(0),
        items_of(
            "cpu.vendor = AuthenticAMD
             cpu.name = AMD Ryzen 9 9950X3D 16-Core Processor
             gpu.count = 2
             gpu.0.device = 1002:13C0
             gpu.0.kind = integrated
             gpu.0.vram = 2021.8 MiB
             gpu.0.resizable_bar = off
             gpu.0.bar_max = 256 MiB
             gpu.1.kind = discrete
             gpu.1.name = NVIDIA GeForce RTX 4090
             gpu.1.vram = 24 GiB
             gpu.1.resizable_bar = off
             gpu.1.bar_max = 256 MiB",
        ),
    )
    .expect("snapshot");
    assert_eq!(primary_gpu_device(Inv(Some(&inventory))), None);
    let a = run(
        Some(&inventory),
        &[],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    let d3 = a.item(RuleId::D3, Check::DayZero).expect("D3");
    assert_eq!((d3.title(), d3.state), ("Resizable BAR", State::Advised));
    let texts = a
        .items()
        .iter()
        .flat_map(|i| i.user_texts())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!texts.contains("Smart Access Memory"), "{texts}");
    // The same discrete card with its device id: an NVIDIA primary GPU, still "Resizable BAR"; an AMD one is named.
    let with_id = |device: &str| {
        let mut items = inventory.items().to_vec();
        items.push(Item::new("gpu.1.device", device).expect("valid item"));
        Snapshot::new(ts(0), items).expect("snapshot")
    };
    let nvidia = with_id("10DE:2684");
    assert_eq!(primary_gpu_device(Inv(Some(&nvidia))), Some("10DE:2684"));
    let amd = with_id("1002:7550");
    let a = run(
        Some(&amd),
        &[],
        &Telemetry::default(),
        &PlatformFacts::builtin(),
    );
    assert_eq!(
        a.item(RuleId::D3, Check::DayZero).map(|i| i.title()),
        Some("Smart Access Memory (Resizable BAR)")
    );
}

// --- CPU families (cpu-support.md §7.2, §8.3) -------------------------------------------------------------

/// The day-0 items of the CPU goldens: the CPU-family rules and the two whose titles follow the family (CS-C6).
const GOLDEN_RULES: [RuleId; 7] = [
    RuleId::D1,
    RuleId::D2,
    RuleId::D3,
    RuleId::D5,
    RuleId::D12,
    RuleId::D13,
    RuleId::D14,
];

/// The day-0 rules whose texts depend on the CPU family (CS-C2, CS-C3).
const CPU_RULES: [RuleId; 5] = [
    RuleId::D1,
    RuleId::D5,
    RuleId::D12,
    RuleId::D13,
    RuleId::D14,
];

/// The CPU-family items of an inventory, alone, for its golden; `extra` replaces or adds inventory items.
fn cpu_items_with(name: &str, extra: &[(&str, &str)], cpu: &CpuTelemetry) -> Advice {
    let mut items = fixture(name).items().to_vec();
    for (k, v) in extra {
        items.retain(|i| i.key != *k);
        items.push(Item::new(k, v).expect("valid inventory item"));
    }
    let inventory = Snapshot::new(ts(0), items).expect("snapshot");
    let a = evaluate_with(
        &Inputs {
            now: ts(0),
            inventory: Some(&inventory),
            changes: &[],
            telemetry: &Telemetry::default(),
            facts: builtin_facts(),
        },
        cpu,
    );
    let items = a
        .items()
        .iter()
        .filter(|i| GOLDEN_RULES.contains(&i.rule) && i.check == Check::DayZero)
        .cloned()
        .collect();
    Advice::new(a.as_of, a.inventory_at, items)
}

fn cpu_items(name: &str) -> Advice {
    cpu_items_with(name, &[], &CpuTelemetry::default())
}

/// CS-C2, CS-C3: the CPU-family day-0 items on the CPU fixtures without CPU telemetry: D1's Intel microcode check
/// (Info until the facts review, Intel wording of the flash steps), D5's scope (V-Cache on every core or on both
/// CCDs: nothing to set), D12 on small and APU reservations, D13 on the hybrid part, D14 not applicable without
/// PawnIO.
#[test]
fn cpu_family_fixtures_get_the_family_wording_of_the_day_0_rules() {
    use State::{Advised as A, InsufficientEvidence as I, NotApplicable as N, Ok as K};
    // 250 (AR-10): the AMD fixtures' BIOS is newer than the board facts' newest release: a stale fact, never
    // "current".
    for (name, states) in [
        ("cpu-i9-13900k", [A, N, K, A, N]),
        ("cpu-i5-12400f", [I, N, N, N, N]),
        ("cpu-ryzen-7-9800x3d", [I, N, K, N, N]),
        ("cpu-ryzen-9-9950x3d2", [I, N, K, N, N]),
        ("cpu-ryzen-5-8600g", [I, N, K, N, N]),
        ("cpu-core-ultra-9-285k", [I, N, K, K, N]),
        ("cpu-ryzen-7-7700x", [I, N, K, N, N]),
        ("cpu-ryzen-9-7950x", [I, N, K, N, N]),
        // CPU-SUPPORT: a server processor in a cloud virtual machine; D14 does not apply to a server.
        ("cpu-xeon-platinum-8259cl", [I, N, N, N, N]),
    ] {
        let a = cpu_items(name);
        let got: Vec<State> = CPU_RULES.iter().map(|r| state(&a, *r)).collect();
        assert_eq!(got, states, "{name}");
        golden(name, &a);
    }
    let intel = cpu_items("cpu-i9-13900k");
    let d1 = intel.item(RuleId::D1, Check::DayZero).expect("D1");
    assert_eq!(
        d1.severity,
        Severity::Warning,
        "250: one severity for a microcode fix on both vendors; the caveat lowers the confidence"
    );
    let steps = d1.actions.join(" ");
    assert!(!steps.contains("AMD") && !steps.contains("EXPO"), "{steps}");
}

/// N3A-F09 (BC-1660): two G.Skill modules whose part number does not state the profile kind, at JEDEC 4800 MT/s
/// of their rated 6000: D2's step names the modules' rated profile once, XMP on the Intel board and EXPO or XMP on
/// the AMD one (it read "Enable the the rated (EXPO or XMP) profile" on both).
#[test]
fn a_kit_of_unknown_profile_kind_is_named_once_and_per_vendor() {
    let kit = [
        ("memory.0.part_number", "F5-6000J2836G16GX2-XY9Q"),
        ("memory.0.configured_speed", "4800 MT/s"),
        ("memory.0.speed", "4800 MT/s"),
        ("memory.0.size", "16 GiB"),
        ("memory.1.part_number", "F5-6000J2836G16GX2-XY9Q"),
        ("memory.1.configured_speed", "4800 MT/s"),
        ("memory.1.speed", "4800 MT/s"),
        ("memory.1.size", "16 GiB"),
    ];
    for (name, step) in [
        (
            "cpu-i9-13900k",
            "Enable the modules' rated profile (XMP) in the BIOS.",
        ),
        (
            "cpu-ryzen-7-7700x",
            "Enable the modules' rated profile (EXPO or XMP) in the BIOS.",
        ),
    ] {
        let a = cpu_items_with(name, &kit, &CpuTelemetry::default());
        let d2 = a.item(RuleId::D2, Check::DayZero).expect("D2");
        assert_eq!(d2.state, State::Advised, "{name}");
        assert!(
            d2.actions.first().is_some_and(|s| s.starts_with(step)),
            "{name}: {:?}",
            d2.actions
        );
        golden(&format!("{name}-unknown-profile"), &a);
    }
}

/// CS-C3 with CPU telemetry: the i9-13900K whose board sets no power limit (PawnIO read 4095 W for PL1 and PL2),
/// and the 8600G next to a discrete card with its integrated graphics unused for a week.
#[test]
fn cpu_telemetry_gives_the_power_limit_and_integrated_graphics_advice() {
    let broker = CpuTelemetry {
        power_limits: Some(PowerLimitSummary {
            from: ts(7),
            to: ts(0),
            throttle_seconds: 7 * DAY as u64,
            pl1_w: Some(4095.875),
            pl2_w: Some(4095.875),
            tau_s: Some(56.0),
        }),
        ..CpuTelemetry::default()
    };
    let a = cpu_items_with("cpu-i9-13900k", &[], &broker);
    let d14 = a.item(RuleId::D14, Check::DayZero).expect("D14");
    assert_eq!((d14.state, d14.severity), (State::Advised, Severity::Info));
    assert_eq!(d14.actions.len(), 1, "{:?}", d14.actions);
    golden("cpu-i9-13900k-pawnio", &a);

    let unused = CpuTelemetry {
        igpu_use: vec![IgpuUse {
            gpu: "0".to_owned(),
            from: ts(7),
            to: ts(0),
            active_seconds: 9 * 3600,
            mean_3d: 0.001,
            mean_video: Some(0.0),
            mean_compute: Some(0.0),
            busy_days: 0,
        }],
        ..CpuTelemetry::default()
    };
    let with_card = [
        ("gpu.1.kind", "discrete"),
        ("gpu.1.vram", "16 GiB"),
        ("gpu.count", "2"),
    ];
    let a = cpu_items_with("cpu-ryzen-5-8600g", &with_card, &unused);
    let d12 = a.item(RuleId::D12, Check::DayZero).expect("D12");
    assert_eq!(d12.state, State::Advised);
    golden("cpu-ryzen-5-8600g-with-card", &a);
}

/// CPU-SUPPORT (2026-11-09): with power limits read on a server processor (4095 W, the value that makes D14 advise
/// on a desktop board), D14 does not apply and names no desktop profile: a server's limits are its firmware's, and
/// Intel publishes the TDP only.
#[test]
fn d14_does_not_apply_to_a_server_processor() {
    let broker = CpuTelemetry {
        power_limits: Some(PowerLimitSummary {
            from: ts(7),
            to: ts(0),
            throttle_seconds: 7 * DAY as u64,
            pl1_w: Some(4095.875),
            pl2_w: Some(4095.875),
            tau_s: Some(1.0),
        }),
        ..CpuTelemetry::default()
    };
    let a = cpu_items_with("cpu-xeon-platinum-8259cl", &[], &broker);
    let d14 = a.item(RuleId::D14, Check::DayZero).expect("D14");
    assert_eq!(d14.state, State::NotApplicable);
    assert!(
        d14.summary
            .starts_with("The Xeon Platinum 8259CL is a server processor:"),
        "{}",
        d14.summary
    );
    assert_eq!(d14.actions, Vec::<String>::new());
}

/// CS-C6 (cpu-support.md §7.1, §8.3): on the CPU fixtures, with and without CPU telemetry, no day-0 text (titles and
/// evidence included) names what the family lacks or AMD's names on Intel, and none gives a value for a setting the
/// user decides (`words::problems`, part of `wording_problems`).
#[test]
fn day_0_texts_on_other_cpus_never_name_what_the_family_lacks() {
    const INTEL: [&str; 4] = [
        "cpu-i9-13900k",
        "cpu-i5-12400f",
        "cpu-core-ultra-9-285k",
        "cpu-xeon-platinum-8259cl",
    ];
    const AMD: [&str; 5] = [
        "cpu-ryzen-7-9800x3d",
        "cpu-ryzen-9-9950x3d2",
        "cpu-ryzen-7-7700x",
        "cpu-ryzen-9-7950x",
        "cpu-ryzen-5-8600g",
    ];
    const WITHOUT_VCACHE: [&str; 3] = [
        "cpu-ryzen-7-7700x",
        "cpu-ryzen-9-7950x",
        "cpu-ryzen-5-8600g",
    ];
    let broker = CpuTelemetry {
        power_limits: Some(PowerLimitSummary {
            from: ts(7),
            to: ts(0),
            throttle_seconds: 7 * DAY as u64,
            pl1_w: Some(4095.875),
            pl2_w: Some(4095.875),
            tau_s: Some(56.0),
        }),
        igpu_use: vec![IgpuUse {
            gpu: "0".to_owned(),
            from: ts(7),
            to: ts(0),
            active_seconds: 9 * 3600,
            mean_3d: 0.0,
            mean_video: Some(0.0),
            mean_compute: Some(0.0),
            busy_days: 0,
        }],
        ac: None,
    };
    let check = |name: &str, forbidden: &[&str], cpu: &CpuTelemetry| {
        let a = evaluate_with(
            &Inputs {
                now: ts(0),
                inventory: Some(&fixture(name)),
                changes: &[],
                telemetry: &this_machine_telemetry(),
                facts: builtin_facts(),
            },
            cpu,
        );
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
        for item in a.items() {
            // N3A-F05 (BC-1630): the evidence lines as well, which the card shows under its details.
            let evidence = item.evidence.iter().map(|e| e.value.as_str());
            for text in item.user_texts().into_iter().chain(evidence) {
                for word in forbidden {
                    assert!(
                        !text.contains(word),
                        "{name}: {word:?} in {}: {text}",
                        item.name()
                    );
                }
            }
        }
    };
    for cpu in [&CpuTelemetry::default(), &broker] {
        for name in INTEL {
            check(
                name,
                &[
                    "CCD",
                    "SMT",
                    "V-Cache",
                    "X3D",
                    "EXPO",
                    "Smart Access Memory",
                    "fTPM",
                    "SVM",
                    "Ryzen Master",
                ],
                cpu,
            );
        }
        for name in AMD {
            check(name, &["E-core", "P-core", "Intel PTT", "VT-x"], cpu);
        }
        for name in WITHOUT_VCACHE {
            check(name, &["V-Cache", "X3D", "amd3dvcacheSvc"], cpu);
        }
    }
}

// --- Properties -------------------------------------------------------------------------------------------

const POOL: &[(&str, &[&str])] = &[
    (
        "bios.date",
        &["2025-02-14", "2026-09-03", "02/14/2025", "soon"],
    ),
    ("bios.version", &["1.A50"]),
    (
        "board.product",
        &["MPG X870E CARBON WIFI (MS-7E49)", "OTHER BOARD"],
    ),
    ("bitlocker.c", &["on", "off"]),
    (
        "cpu.microcode",
        &[
            "0x0B404027",
            "0x0B404032",
            "0x0B404035",
            "0x0A601209",
            "zz",
            "0x0000012B",
            "0x0000012F",
        ],
    ),
    ("cpu.model", &["0xB7", "0x97", "B7h"]),
    (
        "cpu.name",
        &[
            "AMD Ryzen 9 9950X3D 16-Core Processor",
            "AMD Ryzen 7 9800X3D 8-Core Processor",
            "AMD Ryzen 9 9950X 16-Core Processor",
            "AMD Ryzen 5 1234X3D",
            "AMD Ryzen 9 9950X3D2 16-Core Processor",
            "13th Gen Intel(R) Core(TM) i9-13900KF",
            "12th Gen Intel(R) Core(TM) i5-12400",
        ],
    ),
    ("cpu.hybrid", &["yes", "no", "maybe"]),
    ("cpu.pkg0.ccd0.kind", &["p_cores", "cores", "ccd"]),
    ("cpu.pkg0.ccd0.l3_bytes", &["100663296", "33554432", "x"]),
    ("cpu.pkg0.ccd1.l3_bytes", &["100663296", "33554432"]),
    (
        "cpu.vendor",
        &["AuthenticAMD", "GenuineIntel", "HygonGenuine"],
    ),
    // D-10: the page file's drive on a hard disk or an SSD, or a class not known.
    ("disk.0.class", &["nvme", "ssd", "hdd", "unknown"]),
    ("disk.0.volumes", &["C:", "C: E:"]),
    ("disk.1.class", &["hdd", "ssd"]),
    ("disk.1.volumes", &["D:", "D: E:"]),
    ("game_mode", &["on", "off"]),
    ("gpu.0.bar_max", &["256 MiB", "16 GiB"]),
    ("gpu.0.device", &["1002:13C0", "1002:7550"]),
    ("gpu.0.kind", &["discrete", "integrated"]),
    ("gpu.0.resizable_bar", &["on", "off", "unknown"]),
    ("gpu.0.vram", &["2021.8 MiB", "16188.5 MiB", "8 GiB"]),
    ("gpu.1.bar_max", &["256 MiB", "16 GiB"]),
    ("gpu.1.device", &["1002:7550", "10DE:2684"]),
    ("gpu.1.kind", &["discrete", "integrated"]),
    ("gpu.1.resizable_bar", &["on", "off", "unknown"]),
    ("gpu.1.vram", &["16 GiB", "512 MiB"]),
    ("hvci.state", &["running", "off"]),
    (
        "memory.0.configured_speed",
        &["4800 MT/s", "6000 MT/s", "0"],
    ),
    (
        "memory.0.part_number",
        &[
            "F5-6000J3040G32GX2-FX5",
            "KF560C30BBEK2-64",
            "CT32G48C40U5",
            "Unknown",
        ],
    ),
    ("memory.0.size", &["32 GiB", "16 GiB", "0 B"]),
    ("memory.0.locator", &["DIMMA2", "DIMMA1", "DIMM 0"]),
    ("memory.0.bank", &["P0 CHANNEL A", "BANK 0", "P0 CHANNEL B"]),
    ("memory.1.locator", &["DIMMB2", "DIMMA1", "ChannelB-DIMM0"]),
    ("memory.1.bank", &["P0 CHANNEL B", "P0 CHANNEL A"]),
    ("memory.slot.0.locator", &["DIMMA1"]),
    ("memory.slot.0.bank", &["P0 CHANNEL A"]),
    ("memory.slot.0.populated", &["yes", "no"]),
    ("memory.slot.1.locator", &["DIMMB1", "DIMM 1"]),
    ("memory.slot.1.bank", &["P0 CHANNEL B", "BANK 1"]),
    ("memory.slot.1.populated", &["no", "maybe"]),
    ("memory.1.configured_speed", &["4800 MT/s", "6000 MT/s"]),
    (
        "memory.1.part_number",
        &["F5-6000J3040G32GX2-FX5", "F5-6000J3038F16GX2-TZ5N"],
    ),
    ("power.mode", &["best_power_efficiency", "balanced"]),
    (
        "pagefile.config",
        &[
            "?:\\pagefile.sys",
            "C:\\pagefile.sys 20480 40960",
            "C:\\pagefile.sys 1024 2048",
        ],
    ),
    (
        "pagefile.files",
        &[
            "C:\\pagefile.sys",
            "D:\\pagefile.sys",
            "D:\\pagefile.sys; E:\\pagefile.sys",
            "zz",
        ],
    ),
    (
        "pagefile.mode",
        &["automatic", "custom", "system managed", "none"],
    ),
    (
        "path.000.acl",
        &[
            "admin-only",
            "missing",
            "writable by non-admins: Authenticated Users (0x001301BF)",
        ],
    ),
    ("path.000.dir", &["C:\\A"]),
    ("path.000.parent", &["C:\\"]),
    (
        "path.000.parent_acl",
        &[
            "admin-only",
            "creatable by non-admins: Authenticated Users (0x00000004)",
            "creatable by service accounts only: S-1-5-80-1",
            "unreadable: denied",
            "no existing parent folder",
            "something else",
        ],
    ),
    (
        "path.001.acl",
        &[
            "admin-only",
            "writable by non-admins: S-1-5-80-1-2 (0x001F01FF)",
            "writable by service accounts only: S-1-5-80-1",
            "unreadable: denied",
            "something else",
        ],
    ),
    ("path.001.dir", &["C:\\B"]),
    ("path.error", &["the PATH could not be read"]),
    (
        "power.plan",
        &[
            "Balanced",
            "High performance",
            "381b4222-f694-41f0-9685-ff5bb260df2e",
            "Power saver",
        ],
    ),
    ("vbs.state", &["running", "off"]),
    ("wsl.config", &["absent", "sha256:00", "no user profile"]),
    ("x3d.driver", &["1.0.0.12", "absent"]),
    ("x3d.service", &["running", "stopped"]),
    // Item 410: D16's and D17's drives (the Windows disk, two disks of one model), D18's plan and laptop facts.
    (
        "disk.0.model",
        &["WD_BLACK SN850X 2000GB", "WDC WD60EZAZ-00SF3B0"],
    ),
    ("disk.0.system", &["yes", "no"]),
    (
        "disk.1.model",
        &["WDC WD60EZAZ-00SF3B0", "WD_BLACK SN850X 2000GB"],
    ),
    (
        "power.plan_guid",
        &[
            "381b4222-f694-41f0-9685-ff5bb260df2e",
            "a1841308-3541-4fab-bc81-f71556f20b4a",
        ],
    ),
    ("system.chassis", &["desktop", "laptop"]),
];

/// Item 410: D16's error counts, absurd values included (a count no drive reports, a rise above a lower first value).
fn random_span(rng: &mut Rng) -> Option<CounterSpan> {
    const COUNTS: [u64; 5] = [0, 1, 8, 16, u64::MAX];
    rng.chance(0.7).then(|| {
        let first = COUNTS[usize::try_from(rng.below(5)).unwrap_or(0)];
        let last = COUNTS[usize::try_from(rng.below(5)).unwrap_or(0)];
        let rises = u32::try_from(rng.below(3)).unwrap_or(0);
        CounterSpan {
            first,
            first_at: ts(9),
            last,
            last_at: ts(0),
            rises,
            last_rise_at: (rises > 0).then(|| ts(1)),
        }
    })
}

/// Item 410: one of D16's state readings (warning bits, spare, wear), absurd values included.
fn random_reading(rng: &mut Rng) -> Option<HealthReading> {
    const VALUES: [f64; 12] = [
        0.0,
        1.0,
        2.0,
        4.0,
        8.0,
        0.05,
        1.03,
        f64::NAN,
        f64::INFINITY,
        -1.0,
        256.0,
        1e300,
    ];
    rng.chance(0.7).then(|| HealthReading {
        at: ts(rng.range_i64(0, 3)),
        value: VALUES[usize::try_from(rng.below(12)).unwrap_or(0)],
    })
}

/// Item 410: D16's drives, D18's power readings and D19's links, absurd values included.
fn random_new_checks(rng: &mut Rng) -> (Vec<DriveHealth>, Option<PowerState>, Vec<WiredLink>) {
    let drives = (0..rng.below(3))
        .map(|_| {
            let on_nvme = rng.chance(0.5);
            let mut d = if on_nvme {
                DriveHealth::new(&nvme().model, DiskProtocol::Nvme)
            } else {
                DriveHealth::new("WDC WD60EZAZ-00SF3B0", DiskProtocol::Ata)
            };
            if on_nvme {
                d.media_errors = random_span(rng);
                d.critical_warning = random_reading(rng);
                d.spare = random_reading(rng);
            } else {
                d.reallocated = random_span(rng);
                d.pending = random_span(rng);
                d.uncorrectable = random_span(rng);
            }
            d.wear = random_reading(rng);
            d
        })
        .collect();
    const FLAGS: [f64; 4] = [0.0, 1.0, 0.5, f64::NAN];
    const MODES: [f64; 8] = [0.0, 1.0, 2.0, 4.0, 5.0, 7.0, 2.5, f64::NAN];
    let power = |rng: &mut Rng, values: &[f64]| {
        rng.chance(0.8).then(|| PowerReading {
            at: ts(0),
            value: values[usize::try_from(rng.below(values.len() as u64)).unwrap_or(0)],
        })
    };
    let state = rng.chance(0.6).then(|| PowerState {
        saver: power(rng, &FLAGS),
        mode: power(rng, &MODES),
        ac: power(rng, &FLAGS),
        battery: rng.chance(0.4),
    });
    const SPEEDS: [f64; 9] = [10e6, 100e6, 1e9, 2.5e9, 3e6, f64::NAN, 0.0, -1.0, 1e15];
    let speed = |rng: &mut Rng| SPEEDS[usize::try_from(rng.below(9)).unwrap_or(0)];
    let links = (0..rng.below(3))
        .map(|_| WiredLink {
            at: ts(0),
            bits: speed(rng),
            max_bits: rng.chance(0.5).then(|| speed(rng)),
            ethernet: [None, Some(true), Some(false)][usize::try_from(rng.below(3)).unwrap_or(0)],
        })
        .collect();
    (drives, state, links)
}

/// Item 530 (BC-977): series of the day-0 inputs whose readings could not be read, of any series a rule looks for and
/// of the drive models of the random drives, an empty entity, the entities of D13's and D18's `power.ac` reads, an
/// absurd duration and a cause with markup included.
fn random_not_read(rng: &mut Rng) -> Vec<NotRead> {
    // Review 530: with the series that D12, D13, D14 and D18 read from it since. Item 645 (BC-3881): D13 and D18 take
    // a `power.ac` entry only with the entity of their own read (`AC_WINDOW_ENTITY`, `POWER_STATE_ENTITY`), so both
    // are among the entities drawn.
    const METRICS: [&str; 20] = [
        "mem.commit",
        "mem.commit.limit",
        "mem.available",
        "mem.total",
        "cpu.voltage.soc",
        "disk.crc_errors",
        "disk.media_errors",
        "disk.critical_warning",
        "disk.wear",
        "net.link.rx",
        "net.rx",
        "net.wifi.rssi",
        "cpu.pl1.limit",
        "cpu.pl2.limit",
        "cpu.throttle",
        "power.ac",
        "power.saver",
        "power.effective_mode",
        "label.state",
        "gpu.util.3d",
    ];
    const SECONDS: [u64; 4] = [0, 1, 14_400, u64::MAX];
    (0..rng.below(3))
        .map(|_| {
            let metric = METRICS[usize::try_from(rng.below(20)).unwrap_or(0)];
            NotRead {
                metric: metric.to_owned(),
                entity: [
                    nvme().model,
                    "WDC WD60EZAZ-00SF3B0".to_owned(),
                    "mem".to_owned(),
                    String::new(),
                    AC_WINDOW_ENTITY.to_owned(),
                    POWER_STATE_ENTITY.to_owned(),
                ][usize::try_from(rng.below(6)).unwrap_or(0)]
                .clone(),
                seconds: SECONDS[usize::try_from(rng.below(4)).unwrap_or(0)],
                cause: format!(
                    "{metric}: the block of 2026-10-03T08:00:00Z does not decode (<b>bad</b>)"
                ),
                oldest: rng.chance(0.25),
            }
        })
        .collect()
}

/// The keys of the random change events; the identity keys (#85) move devices between indices.
const CHANGE_KEYS: &[&str] = &[
    "bios.version",
    "cpu.microcode",
    "gpu.0.resizable_bar",
    "gpu.1.resizable_bar",
    "gpu.0.device",
    "gpu.1.device",
    "memory.0.configured_speed",
    "memory.1.part_number",
    "memory.0.locator",
    "memory.1.locator",
    "vbs.state",
    "game_mode",
    "power.plan",
    "x3d.service",
    "x3d.driver",
];

fn pick<'a>(rng: &mut Rng, values: &[&'a str]) -> &'a str {
    let i = usize::try_from(rng.below(values.len() as u64)).unwrap_or(0);
    values.get(i).copied().unwrap_or_default()
}

fn shuffle<T>(rng: &mut Rng, v: &mut [T]) {
    for i in (1..v.len()).rev() {
        let j = usize::try_from(rng.below(i as u64 + 1)).unwrap_or(0);
        v.swap(i, j);
    }
}

struct Case {
    items: Vec<Item>,
    changes: Vec<ChangeEvent>,
    telemetry: Telemetry,
    cpu: CpuTelemetry,
}

/// D12-D14's telemetry, from the pools of their own property (`cpu_rules_tests.rs`), absurd values included.
fn random_cpu(rng: &mut Rng) -> CpuTelemetry {
    let floats = [
        0.0,
        -1.0,
        1e300,
        f64::NAN,
        f64::INFINITY,
        125.0,
        4095.875,
        0.5,
    ];
    let f = |rng: &mut Rng| {
        rng.chance(0.7)
            .then(|| floats[usize::try_from(rng.below(8)).unwrap_or(0)])
    };
    let s = |rng: &mut Rng| [0, 1, 3600, u64::MAX][usize::try_from(rng.below(4)).unwrap_or(0)];
    let at = |rng: &mut Rng| ts(rng.range_i64(-3, 9));
    CpuTelemetry {
        igpu_use: (0..rng.below(2))
            .map(|_| IgpuUse {
                gpu: pick(rng, &["0", "1", "x"]).to_owned(),
                from: at(rng),
                to: at(rng),
                active_seconds: s(rng),
                mean_3d: f(rng).unwrap_or(0.0),
                mean_video: f(rng),
                mean_compute: f(rng),
                busy_days: [0, 1, 2, u32::MAX][usize::try_from(rng.below(4)).unwrap_or(0)],
            })
            .collect(),
        power_limits: rng.chance(0.5).then(|| PowerLimitSummary {
            from: at(rng),
            to: at(rng),
            throttle_seconds: s(rng),
            pl1_w: f(rng),
            pl2_w: f(rng),
            tau_s: f(rng),
        }),
        ac: rng.chance(0.5).then(|| AcPower {
            on_ac_seconds: s(rng),
            on_battery_seconds: s(rng),
        }),
    }
}

/// Item 410 (BC-3148): whether a day-0 ceiling says what kind of figure it gives, as the workload ceilings do since
/// item 405 (`tests/workload_advice.rs`): an upper bound, an estimate, or a value measured on this PC. Every day-0
/// ceiling names its kind, those without a figure included.
fn names_its_kind(ceiling: &str) -> bool {
    let lower = ceiling.to_lowercase();
    ["upper bound", "estimate", "measured on this pc"]
        .iter()
        .any(|k| lower.contains(k))
}

/// Whether a text shows a number that is not one: `NaN`, `inf` or `infinity` as a word.
fn shows_a_non_number(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
        ["nan", "inf", "infinity"]
            .iter()
            .any(|x| w.eq_ignore_ascii_case(x))
    })
}

fn random_case(rng: &mut Rng) -> Case {
    let mut items = Vec::new();
    for (key, values) in POOL {
        let p = if *key == "path.error" { 0.05 } else { 0.6 };
        if rng.chance(p) {
            items.push(Item::new(key, pick(rng, values)).expect("valid"));
        }
    }
    let speeds = ["4800 MT/s", "6000 MT/s", "on", "off", "running", "A", "B"];
    let mut changes: Vec<ChangeEvent> = Vec::new();
    for _ in 0..rng.below(6) {
        let key = pick(rng, CHANGE_KEYS);
        let at = ts(rng.range_i64(0, 20));
        if changes.iter().any(|c| c.key == key && c.at == at) {
            continue;
        }
        changes.push(ChangeEvent {
            at,
            key: key.to_owned(),
            old: rng.chance(0.9).then(|| pick(rng, &speeds).to_owned()),
            new: rng.chance(0.9).then(|| pick(rng, &speeds).to_owned()),
        });
    }
    // Absurd values included: a summary that cannot be a reading is no data (section 15).
    let volts = [
        0.9,
        1.29,
        1.3,
        1.31,
        1.4,
        f64::NAN,
        f64::INFINITY,
        -1.0,
        1.0e9,
    ];
    let soc_voltage = rng.chance(0.5).then(|| {
        let peak_volts = volts
            .get(usize::try_from(rng.below(9)).unwrap_or(0))
            .copied()
            .unwrap_or(1.0);
        SocVoltageSummary {
            from: ts(30),
            to: ts(0),
            seconds: rng.below(3_000_000),
            peak_volts,
            peak_at: ts(rng.range_i64(0, 30)),
            recent_peak_volts: rng.chance(0.7).then(|| {
                volts
                    .get(usize::try_from(rng.below(9)).unwrap_or(0))
                    .copied()
                    .unwrap_or(1.0)
            }),
            sustained_minutes: u32::try_from(rng.below(4)).unwrap_or(0),
        }
    });
    let memory = rng.chance(0.5).then(|| {
        let mut m = MemorySummary {
            seconds: pick(rng, &["100", "4000", "604800"]).parse().unwrap_or(0),
            commit_high_seconds: pick(rng, &["0", "30", "60", "5000"]).parse().unwrap_or(0),
            physical_pressure_seconds: pick(rng, &["0", "900"]).parse().unwrap_or(0),
            commit_peak_bytes: rng.range_i64(20, 90) as u64 * GB,
            ..commit_pressure()
        };
        // D-10: the RAM short too on 2 days.
        if rng.chance(0.5) {
            m.detail.low_available_days = vec![(Date::of(ts(2)), 450), (Date::of(ts(1)), 450)];
            m.detail.low_available = EpisodeStats::of(&[(ts(2), 450), (ts(1), 450)]);
        }
        m
    });
    let mut disks = Vec::new();
    for _ in 0..rng.below(3) {
        let first = rng.below(800);
        disks.push(match rng.below(3) {
            0 => smr_hdd(first, first + rng.below(3)),
            1 => DiskSummary {
                model: "WDC WD40EZAZ-00SF3B0".to_owned(),
                protocol: DiskProtocol::Ata,
                crc_errors: rng.chance(0.5).then_some(CounterSpan {
                    first,
                    first_at: ts(3),
                    last: first,
                    last_at: ts(0),
                    rises: 0,
                    last_rise_at: None,
                }),
            },
            _ => nvme(),
        });
    }
    let primary = [LinkKind::WiFi, LinkKind::Ethernet, LinkKind::Other];
    let network = rng.chance(0.5).then(|| {
        let i = usize::try_from(rng.below(3)).unwrap_or(0);
        let mut n = network(
            primary.get(i).copied().unwrap_or(LinkKind::WiFi),
            u32::try_from(rng.below(6)).unwrap_or(0),
            u32::try_from(rng.below(3)).unwrap_or(0),
        );
        if rng.chance(0.3) {
            n.wifi_degraded_episodes = None;
            n.wan_bound_episodes = None;
        }
        n
    });
    // G-01: the System log per day and kind: usable entries of every kind, and absurd ones (no event, times outside
    // their day, a day that is not a midnight, the extremes of the time range, a window that runs backwards).
    let system_log = rng.chance(0.5).then(|| {
        let day_us = DAY * 1_000_000;
        let days = (0..rng.below(6))
            .map(|_| {
                // Every kind of the list, whatever its length (BC-3428).
                let kind = SystemEvent::ALL
                    .get(usize::try_from(rng.below(SystemEvent::ALL.len() as u64)).unwrap_or(0))
                    .copied()
                    .unwrap_or(SystemEvent::StopError);
                let day =
                    (NOW * 1_000_000).div_euclid(day_us) * day_us - rng.range_i64(0, 31) * day_us;
                let first = day + rng.range_i64(0, day_us / 2);
                let last = first + rng.range_i64(0, day_us / 2);
                let count = u32::try_from(rng.range_i64(1, 150)).unwrap_or(1);
                let entry = LogDay {
                    day: Timestamp::from_micros(day),
                    kind,
                    count,
                    capped: count >= 100,
                    first: Timestamp::from_micros(first),
                    last: Timestamp::from_micros(if count == 1 { first } else { last }),
                };
                match rng.below(8) {
                    0 => LogDay { count: 0, ..entry },
                    1 => LogDay {
                        first: Timestamp::from_micros(last + 1),
                        ..entry
                    },
                    2 => LogDay {
                        day: Timestamp::from_micros(day + 1),
                        ..entry
                    },
                    3 => LogDay {
                        day: Timestamp::from_micros(i64::MIN),
                        first: Timestamp::from_micros(i64::MIN),
                        last: Timestamp::from_micros(i64::MAX),
                        count: u32::MAX,
                        ..entry
                    },
                    _ => entry,
                }
            })
            .collect();
        let (from, to) = if rng.chance(0.1) {
            (ts(0), ts(30))
        } else {
            (ts(rng.range_i64(0, 31)), ts(0))
        };
        SystemLog { from, to, days }
    });
    // D11: an NVMe drive (an SSD by its health series when it is among the disks) with random fills and rates, and a
    // random latest reading (370, review F01: absurd ones included).
    let fills = [
        0.3,
        0.6,
        0.7,
        0.8,
        0.9,
        f64::NAN,
        -1.0,
        2.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    let rates = [100e6, 400e6, f64::NAN, -1.0, 0.0];
    let drive_writes = if rng.chance(0.5) {
        let days = (0..rng.below(20))
            .map(|n| DriveDay {
                day: Timestamp::from_secs(NOW - (n as i64 + 1) * DAY),
                fill: rng
                    .chance(0.8)
                    .then(|| fills[usize::try_from(rng.below(10)).unwrap_or(0)]),
                long_write_rates: (0..rng.below(8))
                    .map(|_| rates[usize::try_from(rng.below(5)).unwrap_or(0)])
                    .collect(),
            })
            .collect();
        vec![DriveWrites {
            model: nvme().model,
            days,
            latest_fill: rng.chance(0.5).then(|| LatestFill {
                at: Timestamp::from_secs(NOW - rng.range_i64(0, DAY)),
                fill: fills[usize::try_from(rng.below(10)).unwrap_or(0)],
            }),
            not_read: Vec::new(),
        }]
    } else {
        Vec::new()
    };
    let (drive_health, power_state, wired_links) = random_new_checks(rng);
    // Item 419: D17's free space, absurd values included, on the model of the Windows disk of the pool.
    const FREE: [f64; 9] = [0.0, 1.5e9, 2.99e9, 3e9, 7.4e9, 11e9, 412e9, f64::NAN, -1.0];
    let drive_free = (0..rng.below(3))
        .map(|_| DriveFree {
            model: nvme().model,
            at: Timestamp::from_secs(NOW - rng.range_i64(0, DAY)),
            bytes: FREE[usize::try_from(rng.below(9)).unwrap_or(0)],
        })
        .collect();
    Case {
        items,
        changes,
        telemetry: Telemetry {
            soc_voltage,
            memory,
            disks,
            drive_writes,
            network,
            system_log,
            workload_use: None,
            drive_health,
            power_state,
            wired_links,
            drive_free,
            not_read: random_not_read(rng),
        },
        cpu: random_cpu(rng),
    }
}

/// The built-in facts, parsed once for the whole test binary: `PlatformFacts::builtin` parses the compiled-in
/// `oem.tsv` (about 2 000 rows), and the property tests evaluate thousands of cases (BC-255).
fn builtin_facts() -> &'static PlatformFacts {
    static FACTS: OnceLock<PlatformFacts> = OnceLock::new();
    FACTS.get_or_init(PlatformFacts::builtin)
}

fn eval_case(case: &Case, items: Vec<Item>) -> Advice {
    let snapshot = Snapshot::new(ts(0), items).expect("snapshot");
    let inputs = Inputs {
        now: ts(0),
        inventory: Some(&snapshot),
        changes: &case.changes,
        telemetry: &case.telemetry,
        facts: builtin_facts(),
    };
    evaluate_with(&inputs, &case.cpu)
}

/// Every cited input exists: inventory keys in the snapshot or a change event, telemetry parts present,
/// change and System-log events among the inputs; an item that fires has evidence and a confidence. Item 402
/// (TC-A1): every case also meets the structure checks of the goldens: no alert without a step, no advised item
/// left without a step (shown as information by the fallback), a certainty for each conclusion, plain wording and
/// no "NaN" or "inf" in a text.
#[test]
fn rules_never_cite_or_fire_on_evidence_they_were_not_given() {
    perfy_testkit::prop::check("advice-cited-evidence", 3_000, |rng, _| {
        let case = random_case(rng);
        let snapshot = Snapshot::new(ts(0), case.items.clone()).expect("snapshot");
        let advice = eval_case(&case, case.items.clone());
        let mut found: Vec<String> = advice.without_step();
        found.extend(
            advice
                .without_certainty()
                .iter()
                .map(|n| format!("{n}: no certainty")),
        );
        found.extend(advice.wording_problems());
        for item in advice.items() {
            if item.notes.iter().any(|n| n == NO_STEP_NOTE) {
                found.push(format!("{}: advised without a step", item.name()));
            }
            let texts = item.user_texts().into_iter();
            let shown = texts.filter(|t| shows_a_non_number(t));
            found.extend(shown.map(|t| format!("{}: {t:?}", item.name())));
        }
        // Item 410: no known finding is left out any more (D4 without a step that applies is information written for
        // that case; the wording check reads "Intel VT-x (Intel)" and "services.msc" as the names they are). Every
        // day-0 ceiling says what kind of figure it gives (BC-3148).
        for item in advice.items() {
            if let Some(c) = item.ceiling.as_deref().filter(|c| !names_its_kind(c)) {
                found.push(format!("{}: ceiling without its kind: {c}", item.name()));
            }
        }
        if !found.is_empty() {
            return Err(format!("{found:?}\n{}", advice.render()));
        }
        for item in advice.items() {
            if item.state.fires() && (item.evidence.is_empty() || item.confidence.is_none()) {
                return Err(format!(
                    "{} fires without evidence or confidence",
                    item.name()
                ));
            }
            for e in &item.evidence {
                let ok = match &e.source {
                    Source::Inventory(k) => {
                        snapshot.get(k).is_some() || case.changes.iter().any(|c| &c.key == k)
                    }
                    Source::Telemetry(_) => match item.rule {
                        RuleId::D2 => case.telemetry.soc_voltage.is_some(),
                        RuleId::D4 => case.telemetry.memory.is_some(),
                        RuleId::D6 => !case.telemetry.disks.is_empty(),
                        RuleId::D7 => case.telemetry.network.is_some(),
                        RuleId::D11 => {
                            !case.telemetry.drive_writes.is_empty()
                                || !case.telemetry.disks.is_empty()
                        }
                        RuleId::D12 => {
                            case.telemetry.memory.is_some() || !case.cpu.igpu_use.is_empty()
                        }
                        RuleId::D13 => case.cpu.ac.is_some(),
                        RuleId::D14 => case.cpu.power_limits.is_some(),
                        RuleId::D16 => !case.telemetry.drive_health.is_empty(),
                        RuleId::D17 => {
                            !case.telemetry.drive_writes.is_empty()
                                || !case.telemetry.drive_free.is_empty()
                        }
                        RuleId::D18 => case.telemetry.power_state.is_some(),
                        RuleId::D19 => !case.telemetry.wired_links.is_empty(),
                        _ => false,
                    },
                    Source::Change { key, at } => {
                        case.changes.iter().any(|c| &c.key == key && c.at == *at)
                    }
                    // G-01: the time of an event of the log (the first or the last of a day), or the end of the read.
                    Source::SystemLog(at) => case.telemetry.system_log.as_ref().is_some_and(|l| {
                        l.to == *at || l.days.iter().any(|d| d.first == *at || d.last == *at)
                    }),
                    Source::Fact(_) | Source::Derived(_) => true,
                    // DEC-206: D4's cause and episodes come from its memory telemetry.
                    Source::Cause | Source::When => {
                        item.rule == RuleId::D4 && case.telemetry.memory.is_some()
                    }
                };
                if !ok {
                    return Err(format!(
                        "{} cites {:?} which is not an input",
                        item.name(),
                        e.source
                    ));
                }
            }
        }
        Ok(())
    });
}

/// With its whole input family removed, a rule or check never fires.
#[test]
fn rules_without_their_input_family_never_fire() {
    type Strip = fn(&mut Case);
    let families: [(RuleId, Check, Strip); 23] = [
        (RuleId::D1, Check::DayZero, |c| {
            c.items.retain(|i| {
                !(i.key.starts_with("bios.")
                    || i.key.starts_with("board.")
                    || i.key == "cpu.microcode")
            })
        }),
        (RuleId::D2, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("memory."))
        }),
        (RuleId::D3, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("gpu."))
        }),
        (RuleId::D4, Check::DayZero, |c| c.telemetry.memory = None),
        (RuleId::D5, Check::DayZero, |c| {
            c.items.retain(|i| i.key != "cpu.name")
        }),
        (RuleId::D6, Check::DayZero, |c| c.telemetry.disks.clear()),
        (RuleId::D7, Check::DayZero, |c| c.telemetry.network = None),
        (RuleId::D8, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("path."))
        }),
        (RuleId::D9, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("memory."))
        }),
        (RuleId::D10, Check::DayZero, |c| {
            c.items
                .retain(|i| !(i.key.starts_with("system.") || i.key.starts_with("oemtool.")))
        }),
        (RuleId::D11, Check::DayZero, |c| {
            c.telemetry.drive_writes.clear()
        }),
        // Fill levels: without them a drive is never judged slower.
        (RuleId::D11, Check::DayZero, |c| {
            for w in &mut c.telemetry.drive_writes {
                for d in &mut w.days {
                    d.fill = None;
                }
            }
        }),
        (RuleId::D12, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("gpu."))
        }),
        (RuleId::D13, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("cpu."))
        }),
        (RuleId::D14, Check::DayZero, |c| c.cpu.power_limits = None),
        (RuleId::D1, Check::PostBios, |c| {
            c.changes.retain(|e| !e.key.starts_with("bios."))
        }),
        (RuleId::D2, Check::StabilityWatch, |c| {
            c.changes.retain(|e| !e.key.starts_with("memory."))
        }),
        (RuleId::D2, Check::SocVoltage, |c| {
            c.telemetry.soc_voltage = None
        }),
        // Item 410: D16 to D19.
        (RuleId::D16, Check::DayZero, |c| {
            c.telemetry.drive_health.clear()
        }),
        (RuleId::D17, Check::DayZero, |c| {
            c.items.retain(|i| !i.key.starts_with("disk."))
        }),
        (RuleId::D18, Check::DayZero, |c| {
            c.telemetry.power_state = None;
            c.items.retain(|i| !i.key.starts_with("power."));
        }),
        (RuleId::D19, Check::DayZero, |c| {
            c.telemetry.wired_links.clear()
        }),
        // Item 419: without its free space, D17 states a fill level at most and never fires.
        (RuleId::D17, Check::DayZero, |c| {
            c.telemetry.drive_free.clear()
        }),
    ];
    perfy_testkit::prop::check("advice-input-families", 2_000, |rng, _| {
        let base = random_case(rng);
        for (rule, check, strip) in &families {
            let mut case = Case {
                items: base.items.clone(),
                changes: base.changes.clone(),
                telemetry: base.telemetry.clone(),
                cpu: base.cpu.clone(),
            };
            strip(&mut case);
            let advice = eval_case(&case, case.items.clone());
            if let Some(item) = advice.item(*rule, *check)
                && item.state.fires()
            {
                return Err(format!(
                    "{} fires without its inputs:\n{}",
                    item.name(),
                    advice.render()
                ));
            }
        }
        Ok(())
    });
}

/// Shuffled inventory items, disks, change events and System-log events give the same text.
#[test]
fn advice_does_not_depend_on_input_order() {
    perfy_testkit::prop::check("advice-input-order", 2_000, |rng, _| {
        let case = random_case(rng);
        let first = eval_case(&case, case.items.clone()).render();
        let mut shuffled = Case {
            items: case.items.clone(),
            changes: case.changes.clone(),
            telemetry: case.telemetry.clone(),
            cpu: case.cpu.clone(),
        };
        shuffle(rng, &mut shuffled.items);
        shuffle(rng, &mut shuffled.changes);
        shuffle(rng, &mut shuffled.telemetry.disks);
        if let Some(log) = shuffled.telemetry.system_log.as_mut() {
            shuffle(rng, &mut log.days);
        }
        // Item 410: D16's drives and D19's links; item 419: D17's free space.
        shuffle(rng, &mut shuffled.telemetry.drive_health);
        shuffle(rng, &mut shuffled.telemetry.wired_links);
        shuffle(rng, &mut shuffled.telemetry.drive_free);
        let second = eval_case(&shuffled, shuffled.items.clone()).render();
        if first != second {
            return Err(format!("order changed the advice:\n{first}\n---\n{second}"));
        }
        Ok(())
    });
}

/// Values no machine reports, for the fault battery: empty, negative, beyond 64 bits, not a number, units
/// glued on, odd separators.
const ABSURD: &[&str] = &[
    "",
    "0",
    "-1",
    "-9223372036854775808",
    "18446744073709551616",
    "340282366920938463463374607431768211456",
    "1e308",
    "-1e308",
    "NaN",
    "inf",
    "0x7fffffff",
    "4800MT/s",
    "99999999 MT/s",
    "-6000 MT/s",
    "1.2.3.4.5.6.7.8.9",
    "....",
    "2026-02-30",
    "9999-99-99",
    "absent",
    "unknown",
    "true",
    "Z",
];

/// The fault battery (docs/dev/testing.md, "Fault battery"; AGENTS.md §15): inventory values, change events
/// and telemetry no machine reports never make the advice panic, and the advice stays well formed (a firing
/// item has evidence and a confidence; the text renders).
#[test]
fn absurd_inputs_never_panic_and_give_well_formed_advice() {
    perfy_testkit::prop::check("advice-absurd-inputs", 2_000, |rng, _| {
        let mut case = random_case(rng);
        for item in &mut case.items {
            if rng.chance(0.6)
                && let Ok(absurd) = Item::new(&item.key, pick(rng, ABSURD))
            {
                *item = absurd;
            }
        }
        for n in 0..rng.below(4) {
            if let Ok(unknown) = Item::new(&format!("zz.unknown.{n}"), pick(rng, ABSURD)) {
                case.items.push(unknown);
            }
        }
        for change in &mut case.changes {
            change.old = rng.chance(0.5).then(|| pick(rng, ABSURD).to_owned());
            change.new = rng.chance(0.5).then(|| pick(rng, ABSURD).to_owned());
            if rng.chance(0.2) {
                change.at = ts(-rng.range_i64(1, 400));
            }
        }
        let huge = [0, 1, u64::MAX, u64::MAX / 2, 1 << 63];
        let any = |rng: &mut Rng| huge[usize::try_from(rng.below(5)).unwrap_or(0)];
        if let Some(m) = case.telemetry.memory.as_mut() {
            m.seconds = any(rng);
            m.ram_bytes = any(rng);
            m.commit_peak_bytes = any(rng);
            m.commit_limit_at_peak_bytes = any(rng);
            m.commit_high_seconds = any(rng);
            m.available_min_bytes = Some(any(rng));
            m.physical_pressure_seconds = any(rng);
            m.pagefile_usage_peak = [
                None,
                Some(f64::NAN),
                Some(f64::INFINITY),
                Some(-1.0),
                Some(1e300),
            ][usize::try_from(rng.below(5)).unwrap_or(0)];
            if rng.chance(0.3) {
                std::mem::swap(&mut m.from, &mut m.to);
            }
        }
        for d in &mut case.telemetry.disks {
            if let Some(span) = d.crc_errors.as_mut() {
                span.first = any(rng);
                span.last = any(rng);
            }
            if rng.chance(0.3) {
                d.model = pick(rng, ABSURD).to_owned();
            }
        }
        if let Some(n) = case.telemetry.network.as_mut() {
            n.wifi_rssi_median_dbm = [None, Some(i32::MIN), Some(i32::MAX), Some(0), Some(-200)]
                [usize::try_from(rng.below(5)).unwrap_or(0)];
            n.wifi_degraded_episodes = Some(u32::MAX);
            n.wan_bound_episodes = Some(u32::MAX);
        }
        // Item 410: D16's counts and models, D19's speeds.
        for d in &mut case.telemetry.drive_health {
            for span in [&mut d.reallocated, &mut d.media_errors]
                .into_iter()
                .flatten()
            {
                span.first = any(rng);
                span.last = any(rng);
                span.rises = u32::MAX;
            }
            if rng.chance(0.3) {
                d.model = pick(rng, ABSURD).to_owned();
            }
        }
        for l in &mut case.telemetry.wired_links {
            l.bits =
                [f64::MAX, f64::MIN_POSITIVE, 100e6][usize::try_from(rng.below(3)).unwrap_or(0)];
        }
        // Item 419: D17's free space and model.
        for f in &mut case.telemetry.drive_free {
            f.bytes = [f64::MAX, f64::INFINITY, -0.0, 1e300, 2e18]
                [usize::try_from(rng.below(5)).unwrap_or(0)];
            if rng.chance(0.3) {
                f.model = pick(rng, ABSURD).to_owned();
            }
        }
        let items = case.items.clone();
        let advice =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eval_case(&case, items)))
                .map_err(|_| "the advice panicked".to_owned())?;
        for item in advice.items() {
            if item.state.fires() && (item.evidence.is_empty() || item.confidence.is_none()) {
                return Err(format!(
                    "{} fires without evidence or confidence",
                    item.name()
                ));
            }
        }
        if advice.render().is_empty() {
            return Err("empty advice text".to_owned());
        }
        Ok(())
    });
}

/// 432: labels over the month the fixtures' network episodes were counted in (8 h a day), so that D7 may say the
/// link was not weak over that labelled time.
fn labelled_month() -> WorkloadUse {
    WorkloadUse {
        // Local AI use among the labels keeps the memory ceiling's wording of a PC whose labels were not read.
        ai_seconds: 600,
        labelled_days: 30,
        labelled_seconds: 30 * 8 * 3600,
        ..WorkloadUse::default()
    }
}

/// 432 (BC-3236, the class "a verdict states a window it did not observe"): a PC whose service ran about 75 s, with 69
/// labelled seconds on one day, a drive read on one day and error counts read over 75 s, gets no verdict over the
/// 30-day windows: the Wi-Fi link, the SSD fill and the drive health wait for data, and keep what holds at once.
#[test]
fn a_pc_observed_for_seconds_gets_no_verdict_over_a_window_it_did_not_observe() {
    let mut items = fixture("clean").items().to_vec();
    for (k, v) in [
        ("disk.count", "1"),
        ("disk.0.model", "WD_BLACK SN850X 2000GB"),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "C:"),
    ] {
        items.retain(|i| i.key != k);
        items.push(Item::new(k, v).expect("valid inventory item"));
    }
    let inventory = Snapshot::new(ts(0), items).expect("snapshot");
    let span = |seconds: i64| CounterSpan {
        first: 0,
        first_at: Timestamp::from_secs(NOW - seconds),
        last: 0,
        last_at: ts(0),
        rises: 0,
        last_rise_at: None,
    };
    let mut ssd = DriveHealth::new("WD_BLACK SN850X 2000GB", DiskProtocol::Nvme);
    ssd.media_errors = Some(span(75));
    ssd.critical_warning = Some(HealthReading {
        at: ts(0),
        value: 0.0,
    });
    let telemetry = Telemetry {
        disks: vec![nvme()],
        drive_writes: vec![DriveWrites {
            model: "WD_BLACK SN850X 2000GB".to_owned(),
            days: vec![DriveDay {
                day: Timestamp::from_secs(NOW - NOW % 86_400),
                fill: Some(0.94),
                long_write_rates: Vec::new(),
            }],
            latest_fill: None,
            not_read: Vec::new(),
        }],
        network: Some(network(LinkKind::WiFi, 0, 0)),
        workload_use: Some(WorkloadUse {
            labelled_days: 1,
            labelled_seconds: 69,
            ..WorkloadUse::default()
        }),
        drive_health: vec![ssd],
        ..Telemetry::default()
    };
    let a = run(Some(&inventory), &[], &telemetry, &PlatformFacts::builtin());
    for rule in [RuleId::D7, RuleId::D11, RuleId::D16] {
        assert_eq!(state(&a, rule), State::InsufficientEvidence, "{rule:?}");
        let item = a.item(rule, Check::DayZero).expect("item");
        assert!(
            item.missing
                .iter()
                .any(|m| m.starts_with("waiting for data: ")),
            "{rule:?}: {:?}",
            item.missing
        );
        for text in item.user_texts() {
            for window in ["last 30 days", "never weak", "only on 1 day so far"] {
                assert!(!text.contains(window), "{rule:?}: {window} in {text}");
            }
        }
    }
    golden("short-observation", &a);
}
