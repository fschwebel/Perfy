//! `perfy-collector query advice` against a database filled through the store's own APIs: two inventory
//! snapshots (their change events included), an hour of memory, disk health and network samples, read-only.
//! Synthetic values shaped like this machine (docs/design/advisor.md §3): commit near its limit, a rising SATA
//! CRC count on an SMR disk, Wi-Fi primary; the serial in the disk entity key is a placeholder and never
//! printed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::inventory::{Item, Snapshot};
use perfy_model::metrics;
use perfy_model::time::Timestamp;
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::Path;
use std::process::{Command, Output};

/// Commits on `w`'s connection no longer wait for the disk (`synchronous=OFF` in place of the store's `FULL`): this
/// test checks what the store holds, not its durability (BC-3334). The rows and what a reader sees stay the same.
fn no_flush(w: &Writer) {
    w.connection()
        .pragma_update(None, "synchronous", "OFF")
        .expect("synchronous");
}

/// 2026-10-04T12:00:00Z, the "as of" time given with --end.
const NOW_S: i64 = 1_791_115_200;
/// One hour of 1 Hz samples ending 100 s before NOW.
const TICKS: i64 = 3600;
const START_S: i64 = NOW_S - 100 - TICKS;
const GB: f64 = 1e9;

fn snapshot(at_s: i64, pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| Item::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(at_s), items).expect("snapshot")
}

const BASE: &[(&str, &str)] = &[
    ("gpu.0.bar_max", "16 GiB"),
    ("gpu.0.device", "1002:7550"),
    ("gpu.0.vram", "16188.5 MiB"),
    ("pagefile.config", "?:\\pagefile.sys"),
    ("pagefile.mode", "automatic"),
    ("path.000.acl", "admin-only"),
    ("path.000.dir", "C:\\WINDOWS\\system32"),
    (
        "path.001.acl",
        "writable by non-admins: Authenticated Users (0x001301BF)",
    ),
    ("path.001.dir", "C:\\ExampleSDK\\1.0\\Bin"),
    ("path.entries", "2"),
    ("wsl.config", "absent"),
];

fn fill(dir: &TestDir) -> &Path {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    // Two snapshots: Resizable BAR turned on between them (one change event).
    let mut first: Vec<(&str, &str)> = BASE.to_vec();
    first.push(("gpu.0.resizable_bar", "off"));
    let mut second: Vec<(&str, &str)> = BASE.to_vec();
    second.push(("gpu.0.resizable_bar", "on"));
    w.record_inventory(&snapshot(NOW_S - 2 * 86_400, &first))
        .expect("first snapshot");
    w.record_inventory(&snapshot(NOW_S - 3_600, &second))
        .expect("second snapshot");

    let g = GroupId(1);
    w.register_group(g, "fast", 1_000_000).expect("group");
    let t0 = Timestamp::from_secs(START_S);
    let disk = EntityKey::disk("WDC WD60EZAZ-00SF3B0", "PLACEHOLDER").expect("disk key");
    let wifi = EntityKey::net("{00000000-0000-0000-0000-000000000001}").expect("net key");
    let mut reg = |metric: &str, entity: EntityKey, source: &str| -> SeriesId {
        let d = metrics::desc(metric, entity, source).expect("catalogued series");
        w.register_series(&d, g, t0).expect("series")
    };
    let total = reg("mem.total", EntityKey::memory(), "pdh-mem");
    let available = reg("mem.available", EntityKey::memory(), "pdh-mem");
    let commit = reg("mem.commit", EntityKey::memory(), "pdh-mem");
    let limit = reg("mem.commit.limit", EntityKey::memory(), "pdh-mem");
    let pagefile = reg("mem.pagefile.usage", EntityKey::memory(), "pdh-mem");
    let crc = reg("disk.crc_errors", disk, "ata");
    let rx = reg("net.rx", wifi.clone(), "iphlp");
    let tx = reg("net.tx", wifi.clone(), "iphlp");
    let rssi = reg("net.wifi.rssi", wifi, "wlan");
    let sample = |v: f64| Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    };
    for i in 0..TICKS {
        // Commit at 99.6 % of its limit for the last 10 minutes.
        let c = if i >= TICKS - 600 { 81.94 } else { 50.0 };
        let samples = vec![
            (total, sample(66.09 * GB)),
            (available, sample(18.9 * GB)),
            (commit, sample(c * GB)),
            (limit, sample(82.25 * GB)),
            (pagefile, sample(0.03)),
            (crc, sample(if i < TICKS / 2 { 746.0 } else { 751.0 })),
            (rx, sample(2_000_000.0)),
            (tx, sample(100_000.0)),
            (rssi, sample(-58.0)),
        ];
        w.accept(&GroupFrame {
            group: g,
            tick: Timestamp::from_secs(START_S + i),
            samples,
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    dir.path()
}

fn run(dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .args(["query", "--data-dir"])
        .arg(dir)
        .args(["advice", "--end", "2026-10-04T12:00:00Z"])
        .output()
        .expect("the binary starts")
}

#[test]
fn advice_reads_the_inventory_changes_and_telemetry_of_the_store() {
    let dir = TestDir::new("collector-query-advice");
    let out = run(fill(&dir));
    assert!(
        out.status.success(),
        "exit {:?}, stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("UTF-8 output");
    assert!(
        !text.contains("PLACEHOLDER"),
        "the disk serial is never printed"
    );
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/advice.txt");
    perfy_testkit::golden::assert_text(&golden, &text);
}

#[test]
fn advice_on_an_empty_data_directory_is_an_error() {
    let dir = TestDir::new("collector-query-advice-empty");
    let out = run(dir.path());
    assert_eq!(out.status.code(), Some(1));
}

/// A data directory holding one inventory snapshot: `BASE` and `cpu` (the facts of the processor).
fn fill_inventory<'a>(dir: &'a TestDir, cpu: &[(&str, &str)]) -> &'a Path {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    let mut pairs: Vec<(&str, &str)> = BASE.to_vec();
    pairs.extend_from_slice(cpu);
    w.record_inventory(&snapshot(NOW_S - 3_600, &pairs))
        .expect("snapshot");
    w.stage().expect("stage");
    dir.path()
}

const SOC_LINE: &str = "SoC voltage over the last";
const PARKED_LINE: &str = "parked flags of the CCD without V-Cache";
const GAME_LIST_LINE: &str = "Windows game list for the misplaced games";

/// BC-3238: an Intel PC is asked for neither an AMD processor's SoC voltage nor a V-Cache CCD's parked flags and
/// game list, which the report listed as "no data". The line that applies to any GPU stays.
#[test]
fn an_intel_inventory_has_no_line_for_amd_only_inputs() {
    let dir = TestDir::new("collector-query-advice-intel");
    let text = advice_text(fill_inventory(
        &dir,
        &[
            ("cpu.vendor", "GenuineIntel"),
            ("cpu.pkg0.ccd0.kind", "p_cores"),
            ("cpu.pkg0.ccd0.l3_bytes", "33554432"),
            ("cpu.pkg0.ccd1.kind", "e_cluster"),
            ("cpu.pkg0.ccd1.l3_bytes", "4194304"),
        ],
    ));
    for line in [SOC_LINE, PARKED_LINE, GAME_LIST_LINE] {
        assert!(!text.contains(line), "{line}: {text}");
    }
    assert!(text.contains("peak VRAM per main process"), "{text}");
}

/// BC-3238: an inventory without any processor fact is an unknown PC: the lines of AMD-only inputs are not written.
#[test]
fn an_inventory_without_a_processor_has_no_line_for_amd_only_inputs() {
    let dir = TestDir::new("collector-query-advice-unknown-cpu");
    let text = advice_text(fill_inventory(&dir, &[]));
    for line in [SOC_LINE, PARKED_LINE, GAME_LIST_LINE] {
        assert!(!text.contains(line), "{line}: {text}");
    }
}

/// BC-3238: an AMD processor keeps the SoC voltage line, with or without V-Cache; a V-Cache CCD keeps the parked
/// flags and the game list.
#[test]
fn an_amd_inventory_keeps_the_soc_line_and_a_vcache_one_the_x3d_lines() {
    let dir = TestDir::new("collector-query-advice-amd");
    let text = advice_text(fill_inventory(
        &dir,
        &[
            ("cpu.vendor", "AuthenticAMD"),
            ("cpu.pkg0.ccd0.l3_bytes", "33554432"),
            ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ],
    ));
    assert!(text.contains(SOC_LINE), "{text}");
    assert!(!text.contains(PARKED_LINE), "no V-Cache CCD: {text}");
    assert!(!text.contains(GAME_LIST_LINE), "no V-Cache CCD: {text}");

    let dir = TestDir::new("collector-query-advice-amd-vcache");
    let text = advice_text(fill_inventory(
        &dir,
        &[
            ("cpu.vendor", "AuthenticAMD"),
            ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
            ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ],
    ));
    assert!(text.contains(SOC_LINE), "{text}");
    assert!(text.contains(PARKED_LINE), "{text}");
    assert!(text.contains(GAME_LIST_LINE), "{text}");
}

/// `fill_inventory` with a `cpu.parked` flag stored for one logical processor of CCD1 (the store of a PC whose
/// provider stores the flags of every logical processor).
fn fill_inventory_with_parked<'a>(dir: &'a TestDir, cpu: &[(&str, &str)]) -> &'a Path {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    let mut pairs: Vec<(&str, &str)> = BASE.to_vec();
    pairs.extend_from_slice(cpu);
    w.record_inventory(&snapshot(NOW_S - 3_600, &pairs))
        .expect("snapshot");
    let g = GroupId(1);
    w.register_group(g, "fast", 1_000_000).expect("group");
    let d = metrics::desc("cpu.parked", EntityKey::cpu_logical(0, 1, 8, 16), "pdh-cpu")
        .expect("series");
    let parked = w
        .register_series(&d, g, Timestamp::from_secs(START_S))
        .expect("series");
    for i in 0..60 {
        w.accept(&GroupFrame {
            group: g,
            tick: Timestamp::from_secs(START_S + i),
            samples: vec![(
                parked,
                Sample {
                    value: Some(0.0),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    dir.path()
}

/// R433-F04 (BC-3244): a part whose two core groups differ in L3 without V-Cache (core types `p_cores` and
/// `e_cluster`: an AMD part with Zen 5 and Zen 5c CCXs, or an Intel hybrid part) has no V-Cache CCD for the
/// classifier, so it gets no X3D lines even when the provider stored `cpu.parked` flags (it stores them for every
/// PC). A part with V-Cache keeps both lines with the same stored flags. Before the fix the stored flags brought the
/// two lines back on the first kind of part.
#[test]
fn stored_parked_flags_do_not_bring_back_the_x3d_lines_of_a_part_without_vcache() {
    for (name, vendor) in [("amd", "AuthenticAMD"), ("intel", "GenuineIntel")] {
        let dir = TestDir::new(&format!("collector-query-advice-two-types-{name}"));
        let text = advice_text(fill_inventory_with_parked(
            &dir,
            &[
                ("cpu.vendor", vendor),
                ("cpu.pkg0.ccd0.kind", "p_cores"),
                ("cpu.pkg0.ccd0.l3_bytes", "16777216"),
                ("cpu.pkg0.ccd1.kind", "e_cluster"),
                ("cpu.pkg0.ccd1.l3_bytes", "8388608"),
            ],
        ));
        for line in [PARKED_LINE, GAME_LIST_LINE] {
            assert!(!text.contains(line), "{name}: {line}: {text}");
        }
    }
    let dir = TestDir::new("collector-query-advice-vcache-parked");
    let text = advice_text(fill_inventory_with_parked(
        &dir,
        &[
            ("cpu.vendor", "AuthenticAMD"),
            ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
            ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ],
    ));
    assert!(text.contains(PARKED_LINE), "{text}");
    assert!(text.contains(GAME_LIST_LINE), "{text}");
}

/// SOC-ALERT (BC-591): a data directory holding `cpu.voltage.soc` samples of the `rmsdk` source and nothing
/// else. Each sample is (seconds before the "as of" time, value, flags), oldest first.
fn fill_soc<'a>(dir: &'a TestDir, samples: &[(i64, f64, SampleFlags)]) -> &'a Path {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    w.record_inventory(&snapshot(NOW_S - 3_600, BASE))
        .expect("snapshot");
    let g = GroupId(1);
    w.register_group(g, "slow", 1_000_000).expect("group");
    let d = metrics::desc("cpu.voltage.soc", EntityKey::cpu_package(0), "rmsdk").expect("series");
    let soc = w
        .register_series(&d, g, Timestamp::from_secs(NOW_S - 40 * 86_400))
        .expect("series");
    for (before, value, flags) in samples {
        w.accept(&GroupFrame {
            group: g,
            tick: Timestamp::from_secs(NOW_S - before),
            samples: vec![(
                soc,
                Sample {
                    value: Some(*value),
                    flags: *flags,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    dir.path()
}

fn advice_text(dir: &Path) -> String {
    let out = run(dir);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8 output")
}

/// 250 (DEC-209): two runs of 12 consecutive seconds at `volts`, in two separate minutes of the last hour.
fn sustained(volts: f64) -> Vec<(i64, f64, SampleFlags)> {
    (288..300)
        .chain(588..600)
        .rev()
        .map(|b| (b, volts, SampleFlags::NONE))
        .collect()
}

/// BC-591 and SOC-SANE (DEC-181): an IMPLAUSIBLE sample is not used, and the hour it is in is left out whole (its
/// 1.50 V with it); 250 (DEC-209): the clean hour's single sample above the limit is information, a sustained excess
/// is a Warning. `NOW_S` is on the hour, so 7 200 s and more before it is another hour than the last minute.
#[test]
fn a_soc_voltage_peak_above_the_limit_is_a_warning_and_an_implausible_sample_is_ignored() {
    let ok = SampleFlags::NONE;
    let dir = TestDir::new("collector-query-advice-soc-sustained");
    let text = advice_text(fill_soc(&dir, &sustained(1.33)));
    assert!(
        text.contains("D2 Memory profile SoC voltage: alert (Warning"),
        "{text}"
    );
    let dir = TestDir::new("collector-query-advice-soc-high");
    let text = advice_text(fill_soc(
        &dir,
        &[
            (7_240, 1.50, ok),
            (7_220, 2.9, SampleFlags::IMPLAUSIBLE),
            (40, 1.02, ok),
            (30, 1.35, ok),
            (10, 1.1, ok),
        ],
    ));
    assert!(
        text.contains("D2 Memory profile SoC voltage: ok (Info"),
        "a single sample: {text}"
    );
    assert!(text.contains("peak 1.35 V"), "{text}");
    assert!(
        text.contains("SoC voltage over the last 30 days: 3 s"),
        "the clean hour's samples only: {text}"
    );
    assert!(
        !text.contains("2.9") && !text.contains("1.50 V") && !text.contains("1.5 V"),
        "an IMPLAUSIBLE sample and its hour are not used: {text}"
    );

    // Below the limit: no alert, and the implausible 2.9 V is still ignored.
    let dir = TestDir::new("collector-query-advice-soc-low");
    let text = advice_text(fill_soc(
        &dir,
        &[
            (7_220, 2.9, SampleFlags::IMPLAUSIBLE),
            (30, 1.02, ok),
            (20, 1.03, ok),
        ],
    ));
    assert!(!text.contains("SoC voltage: alert"), "{text}");
}

/// SOC-SANE (DEC-181), the 2026-11-06 false alert: samples stored before the SoC range existed, unflagged, of an
/// hour in which the Ryzen Master SDK read 0 V with a 2.344 V spike. That hour is left out whole; no alert.
#[test]
fn an_hour_of_impossible_soc_readings_raises_no_alert() {
    let ok = SampleFlags::NONE;
    let dir = TestDir::new("collector-query-advice-soc-garbage");
    let text = advice_text(fill_soc(
        &dir,
        &[
            (7_240, 0.0, ok),
            (7_231, 2.344, ok),
            (7_230, 2.344, ok),
            (7_217, 1.523, ok),
            (7_200, 0.051, ok),
            (40, 1.02, ok),
            (30, 1.20, ok),
        ],
    ));
    assert!(!text.contains("SoC voltage: alert"), "{text}");
    assert!(
        !text.contains("2.34") && !text.contains("1.52"),
        "the spikes are not used: {text}"
    );
    assert!(
        text.contains("SoC voltage over the last 30 days: 2 s"),
        "the clean hour's two samples only: {text}"
    );
}

/// BC-590: a peak from before the last day, with only values within the limit since, is information; a peak
/// whose last day has no sample keeps the Warning.
#[test]
fn a_soc_voltage_peak_older_than_a_day_is_information_when_the_last_day_is_within_the_limit() {
    let ok = SampleFlags::NONE;
    let day = 86_400;
    let dir = TestDir::new("collector-query-advice-soc-back");
    let text = advice_text(fill_soc(
        &dir,
        &[
            (5 * day, 1.02, ok),
            (4 * day, 1.38, ok),
            (3_600, 1.05, ok),
            (60, 1.04, ok),
        ],
    ));
    assert!(
        text.contains("D2 Memory profile SoC voltage: ok (Info"),
        "{text}"
    );
    assert!(!text.contains("SoC voltage: alert"), "{text}");
    assert!(text.contains("(peak 1.05 V)"), "{text}");

    // 250 (DEC-209): a sustained excess 4 days ago and no sample since keeps the Warning.
    let dir = TestDir::new("collector-query-advice-soc-unknown");
    let mut samples = vec![(5 * day, 1.02, ok)];
    samples.extend(
        sustained(1.38)
            .into_iter()
            .map(|(b, v, f)| (b + 4 * day, v, f)),
    );
    let text = advice_text(fill_soc(&dir, &samples));
    assert!(
        text.contains("D2 Memory profile SoC voltage: alert (Warning"),
        "{text}"
    );
}

// --- D-06 (item 390): D6 counts the rises of the SATA link error count of the last 30 days only ---

/// A data directory holding `disk.crc_errors` readings of one SMR hard disk and nothing else (the serial in the
/// entity key is a placeholder). Each reading is (seconds before the "as of" time, value), oldest first.
fn fill_crc<'a>(dir: &'a TestDir, readings: &[(i64, f64)]) -> &'a Path {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    w.record_inventory(&snapshot(NOW_S - 3_600, BASE))
        .expect("snapshot");
    let g = GroupId(1);
    w.register_group(g, "slow", 1_000_000).expect("group");
    let disk = EntityKey::disk("WDC WD60EZAZ-00SF3B0", "PLACEHOLDER").expect("disk key");
    let d = metrics::desc("disk.crc_errors", disk, "ata").expect("series");
    let crc = w
        .register_series(&d, g, Timestamp::from_secs(NOW_S - 60 * 86_400))
        .expect("series");
    for (before, value) in readings {
        w.accept(&GroupFrame {
            group: g,
            tick: Timestamp::from_secs(NOW_S - before),
            samples: vec![(
                crc,
                Sample {
                    value: Some(*value),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    dir.path()
}

/// The D6 heading and summary lines of an advice text.
fn d6_text(text: &str) -> String {
    let mut lines = text.lines().skip_while(|l| !l.starts_with("D6 ")).take(2);
    format!(
        "{}\n{}",
        lines.next().unwrap_or_default(),
        lines.next().unwrap_or_default()
    )
}

/// Two rises 40 and 35 days ago, none since (a cable change that worked): no longer advised, the count watched with
/// the date of its last rise. The former reading of every kept sample advised a cable check here.
#[test]
fn crc_rises_older_than_30_days_no_longer_advise_a_cable_check() {
    let day = 86_400;
    let dir = TestDir::new("collector-query-advice-crc-old");
    let text = d6_text(&advice_text(fill_crc(
        &dir,
        &[
            (45 * day, 746.0),
            (40 * day, 747.0),
            (35 * day, 751.0),
            (3_600, 751.0),
        ],
    )));
    assert!(
        text.starts_with("D6 SMR hard disk and SATA link: watching (Info"),
        "{text}"
    );
    assert!(
        text.contains(
            "The SATA link error count of WDC WD60EZAZ-00SF3B0 is 751 and has not risen in the last 30 days; it \
             last rose on 2026-08-30."
        ),
        "{text}"
    );
    assert!(!text.contains("PLACEHOLDER"), "{text}");
}

/// After the same older rises, two rises within the last 30 days (the fix did not hold) advise the cable check
/// again; one rise within them is a watch dated with that rise.
#[test]
fn crc_rises_within_30_days_are_still_caught_after_older_ones() {
    let day = 86_400;
    let old = [(45 * day, 746.0), (40 * day, 747.0), (35 * day, 751.0)];
    let dir = TestDir::new("collector-query-advice-crc-recent");
    let mut readings = old.to_vec();
    readings.extend([(20 * day, 752.0), (10 * day, 755.0), (3_600, 755.0)]);
    let text = d6_text(&advice_text(fill_crc(&dir, &readings)));
    assert!(
        text.starts_with("D6 SMR hard disk and SATA link: advised (Warning"),
        "{text}"
    );
    assert!(
        text.contains(
            "rose in the last 30 days: WDC WD60EZAZ-00SF3B0 (2 separate rises, the last on 2026-09-24, to 755)."
        ),
        "{text}"
    );

    let dir = TestDir::new("collector-query-advice-crc-once");
    let mut readings = old.to_vec();
    readings.extend([(10 * day, 752.0), (3_600, 752.0)]);
    let text = d6_text(&advice_text(fill_crc(&dir, &readings)));
    assert!(
        text.starts_with("D6 SMR hard disk and SATA link: watching (Info"),
        "{text}"
    );
    assert!(
        text.contains(
            "The SATA link error count of WDC WD60EZAZ-00SF3B0 rose once in the last 30 days, on 2026-09-24, to 752."
        ),
        "{text}"
    );
}

// --- D4-ROBUST (DEC-142): the commit peak is the second-highest daily peak, without stress-tool seconds ---

const GIB: f64 = (1u64 << 30) as f64;
/// Decimal gigabytes in GiB, to write the figures of advisor.md section 3 (82.25 GB limit).
const GB_IN_GIB: f64 = 1e9 / GIB;
const DAY_S: i64 = 86_400;
/// Seconds of data per fixture day (a day needs an hour to count as a typical day).
const DAY_TICKS: i64 = 3700;

/// One UTC day of the commit fixture: `ago` days before the "as of" day, a base commit all day, and a burst of
/// 120 s at `burst_gib` that holds `holder` (image, private GiB) in the process rows when given.
struct Day {
    ago: i64,
    base_gib: f64,
    burst_gib: f64,
    holder: Option<(&'static str, u64)>,
}

fn day(ago: i64, base_gib: f64, burst_gib: f64, holder: Option<(&'static str, u64)>) -> Day {
    Day {
        ago,
        base_gib,
        burst_gib,
        holder,
    }
}

fn process_row(pid: u64, image: &str, private_mib: u64) -> perfy_model::process::ProcessRow {
    perfy_model::process::ProcessRow {
        pid,
        create_time: pid as i64,
        parent_pid: 4,
        image: std::sync::Arc::from(image),
        cpu_time: Some(156_250),
        working_set: private_mib << 20,
        private_bytes: private_mib << 20,
        io_read_bytes: Some(0),
        io_write_bytes: Some(0),
        threads: 4,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    }
}

/// A store of `days` (each from 06:00 UTC on its day) with 61.6 GiB of RAM and a commit limit of `limit_gib`, and a
/// custom page file of 1 GiB: D4 sizes it (245: a page file Windows manages is information unless its limit stays
/// flat at commit).
fn fill_days<'a>(dir: &'a TestDir, days: &[Day], limit_gib: f64) -> &'a Path {
    use perfy_model::process::{Activity, OtherBucket, ProcessSection, ProcessTick};
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    let inventory: Vec<(&str, &str)> = BASE
        .iter()
        .map(|(k, v)| match *k {
            "pagefile.mode" => (*k, "custom"),
            "pagefile.config" => (*k, "C:\\pagefile.sys 1024 2048"),
            _ => (*k, *v),
        })
        .collect();
    w.record_inventory(&snapshot(NOW_S - 3_600, &inventory))
        .expect("snapshot");
    let g = GroupId(1);
    w.register_group(g, "fast", 1_000_000).expect("group");
    let first = days.iter().map(|d| d.ago).max().unwrap_or(0);
    let t0 = Timestamp::from_secs(NOW_S - first * DAY_S - 6 * 3_600);
    let mut reg = |metric: &str| -> SeriesId {
        let d = metrics::desc(metric, EntityKey::memory(), "pdh-mem").expect("catalogued series");
        w.register_series(&d, g, t0).expect("series")
    };
    let total = reg("mem.total");
    let available = reg("mem.available");
    let commit = reg("mem.commit");
    let limit = reg("mem.commit.limit");
    let sample = |v: f64| Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    };
    let mut ordered: Vec<&Day> = days.iter().collect();
    ordered.sort_by_key(|d| std::cmp::Reverse(d.ago));
    for day in ordered {
        let start = NOW_S - day.ago * DAY_S - 6 * 3_600;
        for i in 0..DAY_TICKS {
            let burst = (1_000..1_120).contains(&i);
            let c = if burst { day.burst_gib } else { day.base_gib };
            let tick = Timestamp::from_secs(start + i);
            let mut rows = vec![process_row(800, "svchost.exe", 30)];
            if let Some((image, gib)) = day.holder.filter(|_| burst) {
                rows.push(process_row(5000, image, gib * 1024));
            }
            let section = ProcessSection {
                group: g,
                tick,
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows,
                    other: OtherBucket {
                        processes: 100,
                        cpu_time: 1_000_000,
                        private_bytes: 4 << 30,
                        io_bytes: 0,
                    },
                    foreground: None,
                },
            };
            w.accept_with_processes(
                &GroupFrame {
                    group: g,
                    tick,
                    samples: vec![
                        (total, sample(61.6 * GIB)),
                        (available, sample(30.0 * GIB)),
                        (commit, sample(c * GIB)),
                        (limit, sample(limit_gib * GIB)),
                    ],
                },
                Some(&section),
            )
            .expect("accept");
        }
    }
    w.stage().expect("stage");
    dir.path()
}

/// The D4 item of the advice text: its heading line and the lines up to the next item.
fn d4_text(text: &str) -> String {
    let start = text.find("D4 Commit pressure").expect("a D4 item");
    let rest = &text[start..];
    let end = rest.find("\n\n").unwrap_or(rest.len());
    rest[..end].to_owned()
}

/// DEC-142: a stress-test run committed 249.5 GiB on one day with 61.6 GiB of RAM; the other days stayed near
/// 40 GiB. Nothing is advised and the tool is named.
#[test]
fn a_stress_test_spike_advises_nothing_and_names_the_tool() {
    let dir = TestDir::new("collector-advice-d4-stress");
    let text = advice_text(fill_days(
        &dir,
        &[
            day(3, 40.0, 41.0, None),
            day(2, 40.0, 249.5, Some(("occt.exe", 190))),
            day(1, 40.0, 42.0, None),
            day(0, 40.0, 41.5, None),
        ],
        260.0,
    ));
    let d4 = d4_text(&text);
    assert!(d4.contains("D4 Commit pressure: ok"), "{d4}");
    assert!(
        d4.contains(
            "The commit charge (the memory programs reserved) reached 249.5 GiB while occt.exe held 190.0 GiB: a stress test, so no page file change is advised."
        ),
        "{d4}"
    );
    assert!(
        !d4.contains("Give the page file on C: a custom size"),
        "{d4}"
    );
}

/// The same spike made by a program the seed list does not know, on two days: the typical peak is the spike, the
/// size would exceed the RAM, so D4 names the holder and advises no pagefile.
#[test]
fn a_recurring_unusual_peak_names_the_holder_and_advises_no_pagefile() {
    let dir = TestDir::new("collector-advice-d4-leak");
    let text = advice_text(fill_days(
        &dir,
        &[
            day(2, 40.0, 249.5, Some(("leakyapp.exe", 190))),
            day(1, 40.0, 249.5, Some(("leakyapp.exe", 190))),
            day(0, 40.0, 41.0, None),
        ],
        260.0,
    ));
    let d4 = d4_text(&text);
    assert!(d4.contains("D4 Commit pressure: ok"), "{d4}");
    assert!(
        d4.contains(
            "The commit charge (the memory programs reserved) reached 249.5 GiB while leakyapp.exe held 190.0 GiB: most likely a stress test or a memory leak, so no page file change is advised."
        ),
        "{d4}"
    );
    assert!(
        !d4.contains("Give the page file on C: a custom size"),
        "{d4}"
    );
}

/// Pressure on every normal day sizes the pagefile from the second-highest day (80 GB), not the highest
/// (81.94 GB), and its maximum stays at the RAM.
#[test]
fn recurring_pressure_sizes_the_pagefile_from_the_second_highest_day() {
    let dir = TestDir::new("collector-advice-d4-recurring");
    let text = advice_text(fill_days(
        &dir,
        &[
            day(3, 50.0, 75.0 * GB_IN_GIB, None),
            day(2, 50.0, 78.0 * GB_IN_GIB, None),
            day(1, 50.0, 80.0 * GB_IN_GIB, None),
            day(0, 50.0, 81.94 * GB_IN_GIB, None),
        ],
        82.25 * GB_IN_GIB,
    ));
    let d4 = d4_text(&text);
    assert!(d4.contains("D4 Commit pressure: advised"), "{d4}");
    assert!(
        d4.contains("typical peak (second-highest of 4 daily peaks)"),
        "{d4}"
    );
    // 80 GB = 74.5 GiB with 61.6 GiB of RAM: 74.5 GiB / 0.85 - 61.6 GiB = 26.1 GiB, rounded up to 27 (REL-F01: the
    // typical peak at 85 % of the limit at most); maximum 2 x 27.
    assert!(
        d4.contains("(peak 74.5 GiB; the limit is the 61.6 GiB of RAM plus the page file)"),
        "{d4}"
    );
    assert!(d4.contains("initial at least 27 GiB"), "{d4}");
    assert!(d4.contains("maximum at least 54 GiB"), "{d4}");
}

/// One day of data: that day is the typical peak.
#[test]
fn a_single_day_uses_that_day() {
    let dir = TestDir::new("collector-advice-d4-single");
    let text = advice_text(fill_days(&dir, &[day(0, 50.0, 76.3, None)], 80.0));
    let d4 = d4_text(&text);
    assert!(d4.contains("D4 Commit pressure: advised"), "{d4}");
    assert!(
        d4.contains("(peak 76.3 GiB; the limit is the 61.6 GiB of RAM plus the page file)"),
        "{d4}"
    );
}

/// An installer image is not a stress tool (BC-314): its seconds still count.
#[test]
fn an_installer_image_is_not_a_stress_tool() {
    let dir = TestDir::new("collector-advice-d4-installer");
    let text = advice_text(fill_days(
        &dir,
        &[day(0, 50.0, 76.3, Some(("OCCT-Setup.exe", 190)))],
        80.0,
    ));
    let d4 = d4_text(&text);
    assert!(d4.contains("D4 Commit pressure: advised"), "{d4}");
}
