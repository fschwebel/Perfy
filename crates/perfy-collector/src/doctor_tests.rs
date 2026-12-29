//! The doctor report on fixture databases: a golden of the rendered report (volatile values redacted) and the
//! problem rules.

use super::*;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::inventory::Item;
use perfy_model::metrics;
use perfy_store::db::{Access, open};
use perfy_store::event::GapCause;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

/// The collector's source reader (`tests/support/process_scan.rs`: production text, comments and test items left
/// out, BC-2402), for the one-copy scan of the privileged-account rule (N4-PRIV-05).
#[path = "../tests/support/process_scan.rs"]
mod process_scan;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

fn snapshot(t: i64, writable: bool) -> Snapshot {
    let acl = if writable {
        "writable by non-admins: Authenticated Users (0x001301BF)"
    } else {
        "admin-only"
    };
    let items = [
        ("display.count", "1"),
        ("display.0.monitor", "ABC 1234"),
        ("display.0.mode", "3840x2160 60.00 Hz"),
        ("display.0.vrr", "not advertised"),
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.vram", "16188.5 MiB"),
        ("gpu.0.bar_max", "256 MiB"),
        ("gpu.0.resizable_bar", "off"),
        ("pagefile.mode", "automatic"),
        ("pagefile.config", r"?:\pagefile.sys"),
        ("wsl.config", "absent"),
        ("path.entries", "2"),
        ("path.writable", if writable { "1" } else { "0" }),
        ("path.missing", "0"),
        ("path.000.dir", r"C:\WINDOWS\system32"),
        ("path.000.acl", "admin-only"),
        ("path.001.dir", r"C:\ExampleSDK\1.0\Bin"),
        ("path.001.acl", acl),
    ];
    Snapshot::new(
        Timestamp::from_secs(t),
        items
            .iter()
            .map(|(k, v)| Item::new(k, v).expect("item"))
            .collect(),
    )
    .expect("snapshot")
}

/// A database with 60 s of self-cost samples, a 9 min suspend gap, then 60 s more; two inventory snapshots
/// (the second turns the BAR on) and, with `writable`, a PATH folder writable by non-admins.
fn fixture(dir: &TestDir, writable: bool) -> std::path::PathBuf {
    let path = dir.join("perfy.db");
    let mut w = Writer::new(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let t0 = NOW - 1800;
    let ids: Vec<SeriesId> = perfy_collect::providers::self_cost::METRICS
        .iter()
        .map(|m| {
            let mut d = metrics::desc(m, EntityKey::system(), "collector").expect("catalogued");
            if matches!(*m, "self.cpu.time" | "self.relabel.busy") {
                d.counter_bits = Some(64);
            }
            w.register_series(&d, GroupId(1), Timestamp::from_secs(t0))
                .expect("series")
        })
        .collect();
    let values = |i: i64| {
        [
            if i == 0 {
                None
            } else {
                Some(0.003 + 0.001 * (i % 3) as f64)
            },
            Some(48.0 * 1_048_576.0),
            Some(31.0 * 1_048_576.0),
            Some(310.0),
            Some(24.0),
            // No relabel ran.
            if i == 0 { None } else { Some(0.0) },
        ]
    };
    let ticks = (0..60).chain(600..660);
    for i in ticks {
        if i == 600 {
            w.record(Event::Suspend {
                ts: Timestamp::from_secs(t0 + 60),
            });
            w.record(Event::Resume {
                ts: Timestamp::from_secs(t0 + 599),
                suspended_at: Some(Timestamp::from_secs(t0 + 60)),
                assumed: false,
            });
        }
        let samples = ids
            .iter()
            .zip(values(i))
            .map(|(&id, v)| {
                (
                    id,
                    Sample {
                        value: v,
                        flags: if v.is_none() {
                            SampleFlags::RESET
                        } else {
                            SampleFlags::NONE
                        },
                    },
                )
            })
            .collect();
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(t0 + i),
            samples,
        })
        .expect("accept");
    }
    w.record_inventory(&snapshot(t0, writable))
        .expect("inventory");
    let mut later = snapshot(t0 + 600, writable).items().to_vec();
    for item in &mut later {
        if item.key == "gpu.0.bar_max" {
            item.value = "16 GiB".to_owned();
        }
        if item.key == "gpu.0.resizable_bar" {
            item.value = "on".to_owned();
        }
    }
    w.record_inventory(&Snapshot::new(Timestamp::from_secs(t0 + 600), later).expect("snapshot"))
        .expect("inventory");
    w.stage().expect("stage");
    path
}

fn sources(with_problem: bool) -> Vec<SourceLine> {
    let mut s = vec![
        SourceLine {
            name: "cpu".to_owned(),
            state: Ok(171),
        },
        SourceLine {
            name: "wi-fi".to_owned(),
            state: Err((ReasonCode::NotPresent, "no WLAN interface".to_owned())),
        },
    ];
    if with_problem {
        s.push(SourceLine {
            name: "gpu temperature".to_owned(),
            state: Err((ReasonCode::NeedsElevation, "access denied".to_owned())),
        });
    }
    s
}

/// Sizes and efficiency depend on SQLite's page use: redacted for the golden (testing.md section 17).
fn redact(r: &mut Report) {
    if let Ok(f) = &mut r.store {
        f.file_bytes = None;
        f.wal_bytes = None;
        f.raw_bytes_per_sample = None;
        f.mb_per_day = None;
        f.year_gb = None;
    }
}

/// CP2-10, gap G4 (cpu-support.md §4.1): the energy-meter channels the power provider does not know are listed in
/// the inventory lines, escaped; none, or an empty list, gives no line.
#[test]
fn the_unknown_energy_meter_channels_are_listed() {
    let with = |value: Option<&str>| {
        let mut items: Vec<Item> = snapshot(NOW, false).items().to_vec();
        if let Some(v) = value {
            items.push(Item::new("emi.unknown_channels", v).expect("item"));
        }
        inventory_lines(&Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot"))
    };
    let lines = with(Some("RAPL_Package0_DRAM,RAPL_Package0_PSYS"));
    assert!(
        lines.contains(
            &"energy meter: channels not read (unknown names): RAPL_Package0_DRAM,RAPL_Package0_PSYS"
                .to_owned()
        ),
        "{lines:?}"
    );
    let escaped = with(Some("RAPL\u{202e}x"));
    assert!(
        escaped
            .iter()
            .any(|l| l.starts_with("energy meter:") && !l.contains('\u{202e}')),
        "{escaped:?}"
    );
    for none in [None, Some("")] {
        assert!(
            !with(none).iter().any(|l| l.starts_with("energy meter:")),
            "{none:?}"
        );
    }
}

#[test]
fn the_report_of_a_fixture_matches_its_golden() {
    let dir = TestDir::new("doctor-golden");
    let db = fixture(&dir, true);
    let mut r = gather(&db, sources(true), Timestamp::from_secs(NOW));
    redact(&mut r);
    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/doctor-report.txt");
    perfy_testkit::golden::assert_text(&golden, &render(&r));
}

// --- ADAPTER-DOCTOR (npu.md section 5.2) ---------------------------------------------------------------------

/// The fixture machines of the adapter lines: this desktop as `doctor` read it on 2026-11-01 (the virtual monitor
/// that aliases the RX 9070, the RX 9070, the Basic Render Driver; the integrated GPU switched off), an
/// Intel laptop with an NPU, and a hybrid laptop whose discrete GPU sleeps (D3) with an NPU and an adapter that
/// sets reserved bits. The laptops' ids, flags, classes, power states and engine names are illustrative until a
/// tester's capture.
fn adapter_machines() -> Vec<(&'static str, Vec<AdapterRow>)> {
    use perfy_win::pci::DevicePower::{D0, D3};
    let row = |ven_dev,
               flags,
               placed,
               base,
               power: Option<perfy_win::pci::DevicePower>,
               engines: &[&str]| AdapterRow {
        ven_dev: Some(ven_dev),
        flags: Some(flags),
        placed,
        pci_base_class: base,
        power,
        engines: engines.iter().map(|e| (*e).to_owned()).collect(),
    };
    let rx_9070 = [
        "3D",
        "Compute 0",
        "Copy",
        "Security 1",
        "Timer 0",
        "Video Codec Engine",
        "Video JPEG 0",
    ];
    vec![
        (
            "this desktop",
            vec![
                row(
                    (0x1002, 0x7550),
                    0x0342,
                    "ignored",
                    Some(0x03),
                    Some(D0),
                    &[],
                ),
                row(
                    (0x1002, 0x7550),
                    0x230B,
                    "gpu",
                    Some(0x03),
                    Some(D0),
                    &rx_9070,
                ),
                AdapterRow {
                    ven_dev: None,
                    flags: Some(0x0105),
                    placed: "ignored",
                    pci_base_class: None,
                    power: Some(D0),
                    engines: vec!["3D".to_owned()],
                },
            ],
        ),
        (
            "an Intel laptop with an NPU",
            vec![
                row(
                    (0x8086, 0x64A0),
                    0x2303,
                    "gpu",
                    Some(0x03),
                    Some(D0),
                    &["3D", "Compute", "Copy", "Video Decode"],
                ),
                row(
                    (0x8086, 0x643E),
                    0x2901,
                    "compute",
                    Some(0x12),
                    Some(D0),
                    &["Compute"],
                ),
            ],
        ),
        (
            "a hybrid laptop with its discrete GPU asleep",
            vec![
                row(
                    (0x8086, 0x7D55),
                    0x2323,
                    "gpu",
                    Some(0x03),
                    Some(D0),
                    &["3D", "Copy"],
                ),
                row(
                    (0x10DE, 0x28E0),
                    0x2311,
                    "gpu",
                    Some(0x03),
                    Some(D3),
                    &["3D", "Compute_0"],
                ),
                row(
                    (0x8086, 0x7D1D),
                    0x2900,
                    "compute",
                    Some(0x12),
                    Some(D0),
                    &["Compute"],
                ),
                row((0x1414, 0x0001), 0x0001_4002, "ignored", None, None, &[]),
            ],
        ),
    ]
}

/// The adapter lines of the three fixture machines (testing.md: doctor golden fixtures).
#[test]
fn the_adapter_lines_of_three_machines_match_their_golden() {
    let text: String = adapter_machines()
        .iter()
        .map(|(name, rows)| {
            let lines: String = adapter_lines(rows)
                .iter()
                .map(|l| format!("  {l}\n"))
                .collect();
            format!("{name}\n{lines}")
        })
        .collect();
    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/doctor-adapters.txt");
    perfy_testkit::golden::assert_text(&golden, &text);
}

/// Privacy (npu.md section 5.2): no line carries a LUID, a PnP instance part or a serial number: only the PCI ids.
#[test]
fn the_adapter_lines_carry_no_identifier_beyond_the_pci_ids() {
    for (_, rows) in adapter_machines() {
        for line in adapter_lines(&rows) {
            assert!(
                !line.contains('\\') && !line.contains('&') && !line.contains("luid"),
                "{line}"
            );
        }
    }
}

/// AGENTS.md section 15: an adapter whose every field is unknown prints `-`; an enumeration that failed prints its
/// reason; a report without the adapters read (fixtures) has no such section; the other sections print in each case.
#[test]
fn unknown_adapters_print_dashes_and_the_other_sections_still_print() {
    let unknown = AdapterRow {
        ven_dev: None,
        flags: None,
        placed: "ignored",
        pci_base_class: None,
        power: None,
        engines: Vec::new(),
    };
    assert_eq!(
        adapter_lines(std::slice::from_ref(&unknown)),
        ["adapter 0: -, flags -, class -, placed ignored, PCI class -, power -, engines: -"]
    );
    let dir = TestDir::new("doctor-adapters");
    let db = fixture(&dir, false);
    for adapters in [
        Some(Ok(vec![unknown.clone()])),
        Some(Ok(Vec::new())),
        Some(Err("D3DKMTEnumAdapters2 failed with 0xC0000001".to_owned())),
        None,
    ] {
        let mut r = gather(&db, sources(false), Timestamp::from_secs(NOW));
        r.adapters = adapters.clone();
        let text = render(&r);
        for section in [
            "\nSources",
            "\nStore (",
            "\nInventory",
            "\nSelf-cost of the collector",
        ] {
            assert!(text.contains(section), "{section:?} in {text}");
        }
        let expected = match &adapters {
            Some(Ok(rows)) if rows.is_empty() => Some("  none listed\n"),
            Some(Ok(_)) => Some("  adapter 0: -, flags -"),
            Some(Err(_)) => Some("  not read: D3DKMTEnumAdapters2 failed"),
            None => None,
        };
        match expected {
            Some(line) => assert!(text.contains(line), "{line:?} in {text}"),
            None => assert!(!text.contains("Graphics and compute adapters"), "{text}"),
        }
        assert!(problems(&r).is_empty(), "the adapters are never a problem");
    }
}

#[test]
fn a_healthy_fixture_has_no_problem_and_the_command_succeeds() {
    let dir = TestDir::new("doctor-healthy");
    let db = fixture(&dir, false);
    let r = gather(&db, sources(false), Timestamp::from_secs(NOW));
    assert_eq!(problems(&r), Vec::<String>::new());
    let c = r.self_cost.as_ref().expect("self-cost");
    let (mean, p95, n) = c.cpu.expect("cpu");
    assert_eq!(
        n, 119,
        "two minutes of samples minus the RESET at the start"
    );
    assert!(
        (mean - 0.004).abs() < 1e-4 && (p95 - 0.005).abs() < 1e-9,
        "{mean} {p95}"
    );
    assert_eq!(r.gaps.1, 1, "the suspend gap");
    assert_eq!(r.gaps.0[0].cause, GapCause::Suspend);
}

/// Item 330: an inventory row that does not read is a problem of the store, and the inventory section counts the
/// newer rows refused under the snapshot it shows, with the newest one's reason; when none of the rows read (the 16
/// newest) is readable, it says so.
#[test]
fn a_refused_inventory_row_is_a_store_problem_and_counted_in_the_inventory_section() {
    let dir = TestDir::new("doctor-inventory-refused");
    let db = fixture(&dir, false);
    let damage = |rows: i64| {
        let conn = open(&db, Access::ReadWrite).expect("open");
        for i in 0..rows {
            conn.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, x'00')",
                [Timestamp::from_secs(NOW - 60 + i).micros()],
            )
            .expect("damaged row");
        }
    };
    let why = "invalid data: inventory snapshot version";
    let read = || {
        let r = gather(&db, sources(false), Timestamp::from_secs(NOW));
        let text = render(&r);
        let start = text.find("\nInventory\n").unwrap_or(0);
        let section: Vec<String> = text[start..]
            .lines()
            .skip(2)
            .take(2)
            .map(str::to_owned)
            .collect();
        (problems(&r), section)
    };
    damage(1);
    let one = read();
    damage(15);
    assert_eq!(
        (one, read()),
        (
            (
                vec![format!("store: 1 inventory snapshot row(s) refused: {why}")],
                vec![
                    "  3 snapshot(s) stored, the last taken 2026-10-04T11:40:00Z".to_owned(),
                    format!("  1 newer row(s) refused (the newest: {why})"),
                ]
            ),
            (
                vec![format!(
                    "store: 16 inventory snapshot row(s) refused: {why}"
                )],
                vec![
                    "  18 snapshot(s) stored, none readable".to_owned(),
                    format!("  16 row(s) read, all refused (the newest: {why})"),
                ]
            )
        )
    );
}

/// Item 519: damages the store of [`fixture`] with rows of each kind that the reads refuse (a blob over its kind's cap,
/// read by its length only, and one that does not decode) in both tables. Inventory: a row over the cap stored before
/// every other (id 0, which the latest read, newest first, never reaches) and an undecodable one after them. Events: an
/// undecodable suspend in the last 24 hours; an undecodable disk-full row three days earlier, which the read of the
/// last 24 hours looks up for an episode reaching into them (519-correctness-1); then a recording change over the cap
/// dated two days earlier, outside the window (the newest row by id). Each of the three event rows has its own reason.
fn damage(db: &std::path::Path) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let over = |cap: usize| i64::try_from(cap + 1).expect("cap");
    conn.execute(
        "INSERT INTO inventory_snapshot (id, ts, data) VALUES (0, ?1, zeroblob(?2))",
        (
            Timestamp::from_secs(NOW - 3600).micros(),
            over(perfy_store::inventory::MAX_BLOB),
        ),
    )
    .expect("inventory row over the cap");
    conn.execute(
        "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, x'00')",
        [Timestamp::from_secs(NOW - 60).micros()],
    )
    .expect("undecodable inventory row");
    // A suspend has no payload: one byte is left over.
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 4, x'01')",
        [Timestamp::from_secs(NOW - 120).micros()],
    )
    .expect("undecodable suspend");
    old_damaged_disk_full(db);
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 9, zeroblob(?2))",
        (
            Timestamp::from_secs(NOW - 2 * 86_400).micros(),
            over(perfy_store::event::MAX_PAYLOAD),
        ),
    )
    .expect("recording change over the cap");
}

/// Item 519 (519-correctness-1): adds a disk-full row three days before [`NOW`] that does not decode (its payload stops
/// inside the varint of the episode's end).
fn old_damaged_disk_full(db: &std::path::Path) {
    open(db, Access::ReadWrite)
        .expect("open")
        .execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, 2, x'80')",
            [Timestamp::from_secs(NOW - 3 * 86_400).micros()],
        )
        .expect("undecodable disk-full row");
}

/// Item 519 (BC-3329): the report of a store with refused rows of each kind in both tables: under the Inventory
/// section, the newer rows the latest read refused and the rows of the whole table refused; under the events, those of
/// the last 24 hours, left out of the counts, the disk-full rows before them that the read looked up, and those of the
/// whole table, each with its own reason; one problem line per table, with the count of the whole table (golden
/// `tests/golden/doctor-report-refused.txt`).
#[test]
fn the_report_of_a_store_with_refused_rows_matches_its_golden() {
    let dir = TestDir::new("doctor-golden-refused");
    let db = fixture(&dir, false);
    damage(&db);
    let mut r = gather(&db, sources(false), Timestamp::from_secs(NOW));
    redact(&mut r);
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/doctor-report-refused.txt");
    perfy_testkit::golden::assert_text(&golden, &render(&r));
}

/// Item 519: each table with refused rows is one problem, counted by the read of every row when it read (each refused
/// row once: the latest inventory read meets one of the two refused rows of its table, the read of the last 24 hours
/// two of the three, the suspend of the window and the disk-full row before it), else by the reads that refused them,
/// with the reason of the window's newest row.
#[test]
fn each_table_with_refused_rows_is_one_problem_counted_by_the_read_of_every_row() {
    let dir = TestDir::new("doctor-refused-problems");
    let db = fixture(&dir, false);
    damage(&db);
    let mut r = gather(&db, sources(false), Timestamp::from_secs(NOW));
    let every_row = problems(&r);
    if let Some(i) = &mut r.inventory {
        i.refused_in_all = None;
    }
    r.events_refused_in_all = None;
    let version = "invalid data: inventory snapshot version";
    assert_eq!(
        (every_row, problems(&r)),
        (
            vec![
                format!("store: 2 inventory snapshot row(s) refused: {version}"),
                "store: 3 event row(s) refused: event payload size in bytes exceeds the limit of 2150"
                    .to_owned(),
            ],
            vec![
                format!("store: 1 inventory snapshot row(s) refused: {version}"),
                "store: 2 event row(s) refused: unexpected trailing bytes".to_owned(),
            ]
        )
    );
}

/// 519-correctness-1: a store whose only refused event row is a disk-full row three days old, which the read of the
/// last 24 hours looks up for an episode reaching into them, reports no refused row of the last 24 hours: the row is
/// named as a disk-full row from before them, and the table's line and problem count it. The line of the last 24 hours
/// counted it before.
#[test]
fn a_refused_disk_full_row_before_the_window_is_not_counted_as_a_row_of_it() {
    let dir = TestDir::new("doctor-refused-before");
    let db = fixture(&dir, false);
    old_damaged_disk_full(&db);
    let r = gather(&db, sources(false), Timestamp::from_secs(NOW));
    let text = render(&r);
    let refused: Vec<&str> = text
        .lines()
        .filter(|l| l.contains(" refused (the newest: "))
        .collect();
    assert_eq!(
        (refused, problems(&r)),
        (
            vec![
                "  1 disk-full event row(s) from before the last 24 h refused (the newest: truncated data): a \
                 disk-full episode that reaches into the last 24 h may be missing from the events and the causes of \
                 gaps above",
                "  1 of the 5 stored event row(s) refused (the newest: truncated data): the timeline, Sessions, \
                 Advice, Compare and the causes of gaps are read without them",
            ],
            vec!["store: 1 event row(s) refused: truncated data".to_owned()]
        )
    );
}

/// R28b-F02: the doctor lists the host's recorded exits with their parts, and a cause the host stays up
/// degraded for is a problem.
#[test]
fn the_host_exits_are_listed_and_a_degraded_part_is_a_problem() {
    use crate::exits::{self, Cause};
    let dir = TestDir::new("doctor-exits");
    let db = fixture(&dir, false);
    let now = Timestamp::from_secs(NOW);
    let data = db.parent().expect("data dir");
    for i in 1..=3i64 {
        exits::record(
            data,
            Cause::Writer,
            Timestamp::from_micros(now.micros() - i * 60_000_000),
        )
        .expect("record");
    }
    let r = gather(&db, sources(false), now);
    let text = render(&r);
    assert_eq!(
        (
            r.host_exits.len(),
            text.contains("\nHost exits (host-exits.txt, last 24 h)\n"),
            text.matches(" writer (host-store)\n").count(),
            problems(&r)
                .iter()
                .filter(|p| p.starts_with("host: 3 exits for the cause \"writer\""))
                .count(),
        ),
        (3, true, 3, 1)
    );
}

#[test]
fn problems_name_unexpected_sources_writable_path_and_store_failures() {
    let dir = TestDir::new("doctor-problems");
    let db = fixture(&dir, true);
    let r = gather(&db, sources(true), Timestamp::from_secs(NOW));
    let p = problems(&r);
    assert_eq!(p.len(), 2, "{p:?}");
    assert!(p[0].starts_with("source gpu temperature: NeedsElevation"));
    assert!(p[1].contains("1 machine PATH directory is writable"));
    let mut out = Vec::new();
    assert_eq!(
        run(
            &db,
            &[],
            Timestamp::from_secs(NOW),
            &AccountClass::NotPrivileged,
            &|| Exposure::Absent,
            &mut out
        ),
        Err("doctor found 1 problem(s)".to_owned()),
        "the command fails (exit code 1) on the PATH finding"
    );
    // A file that is not a Perfy database.
    let foreign = dir.join("foreign.db");
    std::fs::write(&foreign, b"not a database at all, just text").expect("write");
    let r = gather(&foreign, Vec::new(), Timestamp::from_secs(NOW));
    assert!(
        problems(&r)[0].starts_with("store: cannot open the database"),
        "{:?}",
        problems(&r)
    );
}

#[test]
fn the_self_cost_budget_is_a_problem_when_exceeded() {
    let mut r = Report {
        now: Timestamp::from_secs(NOW),
        database: "perfy.db".to_owned(),
        sources: Vec::new(),
        runtimes: Vec::new(),
        pawnio: None,
        store: Err("x".to_owned()),
        store_older_schema: false,
        legacy_store_pending: false,
        inventory: None,
        adapters: None,
        self_cost: Some(SelfCostFacts {
            cpu: Some((0.018, 0.030, 600)),
            working_set: None,
            private_bytes: Some(120e6),
            handles: None,
            threads: None,
            relabel: None,
            not_read: Default::default(),
        }),
        gaps: (Vec::new(), 0),
        gaps_not_read: (Vec::new(), 0),
        last_sample: None,
        events: Vec::new(),
        events_refused: None,
        events_refused_before: None,
        events_refused_in_all: None,
        host_exits: Vec::new(),
        host_degraded: Vec::new(),
    };
    let p = problems(&r);
    assert!(
        p.iter()
            .any(|l| l.ends_with("mean CPU 18.00 ms/s above the budget of 15 ms/s")),
        "{p:?}"
    );
    assert!(
        p.iter()
            .any(|l| l.contains("private bytes 114.4 MiB above the budget of 95.4 MiB")),
        "{p:?}"
    );
    // Item 447: the p95 budget the report prints is checked too.
    assert!(
        p.iter()
            .any(|l| l.ends_with("p95 CPU 30.00 ms/s above the budget of 20 ms/s")),
        "{p:?}"
    );
    r.self_cost = None;
    assert_eq!(problems(&r).len(), 1, "only the store");
}

/// N3R-F09: while the relabel after a classifier upgrade ran in the window, the self-cost warning and the report
/// say how much of the CPU time it took.
#[test]
fn the_self_cost_warning_names_the_relabel_when_it_ran() {
    let dir = TestDir::new("doctor-relabel");
    let path = fixture(&dir, true);
    let mut r = gather(&path, Vec::new(), Timestamp::from_secs(NOW));
    let stored = r.self_cost.as_ref().and_then(|c| c.relabel);
    if let Some(c) = &mut r.self_cost {
        c.cpu = Some((0.052, 0.060, 600));
        c.relabel = Some(0.045);
    }
    let p = problems(&r);
    let text = render(&r);
    assert_eq!(
        (
            stored,
            p.iter().any(|l| l.contains(
                "mean CPU 52.00 ms/s above the budget of 15 ms/s; of which up to 45.00 ms/s for the relabel"
            )),
            text.contains("of which the relabel after a classifier upgrade: mean 45.00 ms/s")
        ),
        (Some(0.0), true, true),
        "{p:?}\n{text}"
    );
}

#[test]
fn percentiles_use_the_nearest_rank() {
    assert_eq!(percentile_95(&[]), None);
    assert_eq!(percentile_95(&[1.0]), Some(1.0));
    let v: Vec<f64> = (1..=100).map(f64::from).collect();
    assert_eq!(percentile_95(&v), Some(95.0));
    let v: Vec<f64> = (1..=10).map(f64::from).collect();
    assert_eq!(percentile_95(&v), Some(10.0));
}

/// SG3a D1: the AMD runtimes are listed with their build; a newer build of the audited branch is flagged as not
/// audited (not a problem: the agent still loads it), a refused runtime is a problem (the agent's AMD sources are
/// off), a missing one is neither.
#[test]
fn amd_runtimes_flag_unaudited_builds_and_refusals() {
    let mut r = gather(
        Path::new("absent-perfy.db"),
        Vec::new(),
        Timestamp::from_secs(NOW),
    );
    let base = problems(&r).len();
    r.runtimes = vec![
        (
            "amdadlx64.dll".to_owned(),
            RuntimeState::Audited("32.0.21030.2001".to_owned()),
        ),
        (
            "atiadlxx.dll".to_owned(),
            RuntimeState::Unaudited("32.0.31100.1000".to_owned()),
        ),
    ];
    let text = render(&r);
    assert!(
        text.contains("amdadlx64.dll: 32.0.21030.2001, an audited build"),
        "{text}"
    );
    assert!(
        text.contains("atiadlxx.dll: 32.0.31100.1000, within the version window (signer not checked here): NOT AN AUDITED BUILD"),
        "{text}"
    );
    // SG3AR-F05: doctor does not check the signer, so it never says it accepted one.
    assert!(!text.contains("accepted by signer"), "{text}");
    assert!(text.contains("the signer is not checked here"), "{text}");
    assert_eq!(
        problems(&r).len(),
        base,
        "an unaudited build is flagged, not a problem"
    );
    r.runtimes.push(("x.dll".to_owned(), RuntimeState::Missing));
    assert_eq!(problems(&r).len(), base);
    r.runtimes.push((
        "y.dll".to_owned(),
        RuntimeState::Refused("version 31.0.1.1 is not allow-listed".to_owned()),
    ));
    let p = problems(&r);
    assert_eq!(p.len(), base + 1);
    assert!(
        p.iter()
            .any(|l| l.starts_with("AMD runtime y.dll: refused")),
        "{p:?}"
    );
}

/// This machine (hw tier): both runtimes are an audited build, or another build of the window (printed).
#[test]
fn hw_the_amd_runtimes_pass_their_window() {
    let runtimes = amd_runtimes();
    assert_eq!(runtimes.len(), 2);
    for (name, state) in runtimes {
        println!("{name}: {state:?}");
        assert!(
            matches!(state, RuntimeState::Audited(_) | RuntimeState::Unaudited(_)),
            "{name}: {state:?}"
        );
    }
}

/// TM-59, SG5-01, DEC-105 Q2: the PawnIO line says what the injected check saw; an exposed device or a failed
/// check is a problem, an absent or refused device is not; an unchecked report (fixtures) has no line.
#[test]
fn the_pawnio_line_reports_exposure_and_only_exposure_or_a_failed_check_is_a_problem() {
    let mut r = gather(
        Path::new("absent-perfy.db"),
        Vec::new(),
        Timestamp::from_secs(NOW),
    );
    let base = problems(&r).len();
    assert!(!render(&r).contains("PawnIO device"), "no line unchecked");
    let cases = [
        (Exposure::Absent, "absent (PawnIO not installed", 0),
        (Exposure::NotExposed, "not exposed to this account", 0),
        (Exposure::Exposed, "EXPOSED: the device opens", 1),
        (Exposure::Unknown(31), "check failed, Win32 error 31", 1),
    ];
    for (exposure, line, extra) in cases {
        r.pawnio = Some(PawnioCheck::Opened {
            exposure,
            unclassified: None,
        });
        let text = render(&r);
        assert!(text.contains(line), "{exposure:?}: {text}");
        let p = problems(&r);
        assert_eq!(p.len(), base + extra, "{exposure:?}: {p:?}");
        if extra == 1 {
            assert!(p.iter().any(|l| l.starts_with("PawnIO: ")), "{p:?}");
        }
    }
}

/// The command runs the injected check exactly once and fails on an exposed device.
#[test]
fn run_uses_the_injected_pawnio_check() {
    let dir = TestDir::new("doctor-pawnio");
    let db = fixture(&dir, false);
    let calls = std::cell::Cell::new(0);
    let check = || {
        calls.set(calls.get() + 1);
        Exposure::Exposed
    };
    let mut out = Vec::new();
    let result = run(
        &db,
        &[],
        Timestamp::from_secs(NOW),
        &AccountClass::NotPrivileged,
        &check,
        &mut out,
    );
    assert_eq!(calls.get(), 1);
    let text = String::from_utf8(out).expect("utf-8");
    assert!(text.contains("PawnIoExposedToNonAdmins"), "{text}");
    assert!(result.is_err(), "{text}");
}

/// SG5-F08: a doctor that the device's DACL admits (SYSTEM, an enabled Administrators group) does not open the
/// device; the line says so and is no problem, where the same report with the device opened read "EXPOSED".
#[test]
fn a_privileged_doctor_does_not_open_the_device_and_reports_no_exposure() {
    let dir = TestDir::new("doctor-pawnio-privileged");
    let db = fixture(&dir, false);
    let calls = std::cell::Cell::new(0);
    let check = || {
        calls.set(calls.get() + 1);
        Exposure::Exposed
    };
    let now = Timestamp::from_secs(NOW);
    let mut out = Vec::new();
    let privileged = run(&db, &[], now, &AccountClass::Privileged, &check, &mut out);
    let text = String::from_utf8(out).expect("utf-8");
    assert_eq!(calls.get(), 0, "the device is not opened");
    assert!(
        text.contains("not checked: this account is SYSTEM or an administrator"),
        "{text}"
    );
    assert!(
        !text.contains("PawnIoExposedToNonAdmins") && !text.contains("EXPOSED"),
        "{text}"
    );
    let mut base = Vec::new();
    let refused = || Exposure::NotExposed;
    let not_exposed = run(
        &db,
        &[],
        now,
        &AccountClass::NotPrivileged,
        &refused,
        &mut base,
    );
    assert_eq!(
        privileged, not_exposed,
        "no problem beyond the report's own: {text}"
    );
}

/// SG5-F08 (N3-SG5R-02, N3-SG5R-03): a token that cannot be read is not taken as privileged: the device is opened
/// as before, its result counts, and the line names the error.
#[test]
fn an_unreadable_token_still_opens_the_device_and_the_line_says_so() {
    let dir = TestDir::new("doctor-pawnio-unclassified");
    let db = fixture(&dir, false);
    let account = classify(Err("OpenProcessToken failed: Win32 error 5".to_owned()));
    assert_eq!(
        account,
        AccountClass::Unclassified("OpenProcessToken failed: Win32 error 5".to_owned())
    );
    let calls = std::cell::Cell::new(0);
    let check = || {
        calls.set(calls.get() + 1);
        Exposure::Exposed
    };
    let mut out = Vec::new();
    let result = run(
        &db,
        &[],
        Timestamp::from_secs(NOW),
        &account,
        &check,
        &mut out,
    );
    let text = String::from_utf8(out).expect("utf-8");
    assert_eq!(calls.get(), 1, "the device is opened: {text}");
    assert!(
        text.contains(
            "EXPOSED: the device opens for this non-administrator account (see Result) \
             (account not classified: OpenProcessToken failed: Win32 error 5)"
        ),
        "{text}"
    );
    assert!(result.is_err(), "the exposure is a problem: {text}");
}

/// SG5-F08 (N3-SG5R-01): the classification follows the device's DACL `D:P(A;;GA;;;SY)(A;;GA;;;BA)` through the
/// shared rule (`perfy_win::token::is_privileged`, BC-2401; its own cases are tested in perfy-win): SYSTEM and an
/// enabled Administrators group are privileged. A filtered (deny-only) Administrators group, a standard account, a
/// service account and an elevated token without the Administrators group (here an elevated Backup Operators
/// token) are not: the device refuses them, so their open still answers the question.
#[test]
fn privileged_tokens_are_system_or_enabled_administrators() {
    let group = |sid: &str, attributes: u32| (sid.to_owned(), attributes);
    let token =
        |user: &str, groups: &[(String, u32)]| classify(Ok((user.to_owned(), groups.to_vec())));
    let user = "S-1-5-21-1-2-3-1001";
    let cases = [
        ("S-1-5-18", vec![], AccountClass::Privileged),
        (
            user,
            vec![group("S-1-5-32-544", 0xF)],
            AccountClass::Privileged,
        ),
        (
            user,
            vec![group("S-1-5-32-544", 0x10)],
            AccountClass::NotPrivileged,
        ),
        (
            user,
            vec![group("S-1-5-32-545", 0x7)],
            AccountClass::NotPrivileged,
        ),
        (
            user,
            vec![group("S-1-5-32-551", 0xF)],
            AccountClass::NotPrivileged,
        ),
        (
            "S-1-5-80-1-2-3-4-5",
            vec![group("S-1-5-32-558", 0x7)],
            AccountClass::NotPrivileged,
        ),
    ];
    for (user, groups, class) in cases {
        assert_eq!(token(user, &groups), class, "{user} {groups:?}");
    }
}

/// This process's own token is read and, as the tests run non-elevated (AGENTS.md section 3), not privileged.
#[test]
fn os_this_process_reads_as_not_privileged() {
    assert_eq!(own_account(), AccountClass::NotPrivileged);
}

/// N4-PRIV-05 (BC-2401): doctor's classification is the shared rule on any token, so a copy of the rule here could
/// not drift from it unseen (N3-SG5R-06: doctor's and perfy-probe's copies had differed). Users and groups are
/// drawn from the SIDs the rule names, near misses and others, with the attributes of real tokens or any value.
#[test]
fn the_classification_is_the_shared_rule_on_any_token() {
    const SIDS: [&str; 7] = [
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-32-545",
        "S-1-5-32-551",
        "S-1-5-18-0",
        "S-1-5-32-5440",
        "S-1-5-21-1-2-3-1001",
    ];
    const ATTRIBUTES: [u32; 6] = [0x0, 0x4, 0x7, 0xF, 0x10, 0x14];
    fn pick<T: Copy>(rng: &mut perfy_testkit::Rng, from: &[T]) -> T {
        from[usize::try_from(rng.below(from.len() as u64)).unwrap()]
    }
    perfy_testkit::check("doctor-classify-is-the-shared-rule", 2000, |rng, _| {
        let user = pick(rng, &SIDS).to_owned();
        let count = rng.below(4);
        let mut groups = Vec::new();
        for _ in 0..count {
            let sid = pick(rng, &SIDS).to_owned();
            let attributes = if rng.chance(0.5) {
                pick(rng, &ATTRIBUTES)
            } else {
                u32::try_from(rng.next_u64() >> 32).unwrap()
            };
            groups.push((sid, attributes));
        }
        let expected = if perfy_win::token::is_privileged(&user, &groups) {
            AccountClass::Privileged
        } else {
            AccountClass::NotPrivileged
        };
        let class = classify(Ok((user.clone(), groups.clone())));
        if class == expected {
            Ok(())
        } else {
            Err(format!(
                "{user} {groups:?}: {class:?}, the rule says {expected:?}"
            ))
        }
    });
}

/// N4-PRIV-05 (BC-2401): the privileged-account rule has one copy, `perfy_win::token::is_privileged`. The group
/// flags it reads (`SE_GROUP_ENABLED` 0x4, `SE_GROUP_USE_FOR_DENY_ONLY` 0x10) are named in production code by
/// perfy-win's `token.rs` only, and by the labels of `rm_probe`'s workstation diagnostic (`GROUP_ENABLED`,
/// `GROUP_DENY_ONLY`), which decide nothing; and each account check of BC-2401 calls the shared rule: doctor's
/// `classify`, the window's PawnIO line and perfy-probe's run. Comments and test code are left out (BC-2402).
#[test]
fn the_privileged_account_rule_has_one_copy() {
    let root = process_scan::crates_root();
    let mut crates: Vec<std::path::PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|d| d.join("Cargo.toml").is_file())
        .collect();
    crates.sort();
    assert!(crates.len() > 15, "{crates:?}");
    let mut found = Vec::new();
    for dir in crates {
        let mut files = Vec::new();
        process_scan::sources(&dir.join("src"), &mut files);
        for path in files {
            let text = process_scan::production(&process_scan::read(&path));
            if ["GROUP_ENABLED", "DENY_ONLY"]
                .iter()
                .any(|name| text.contains(name))
            {
                found.push(process_scan::rel(&root, &path));
            }
        }
    }
    assert_eq!(
        found,
        ["perfy-broker/src/wksta_diag.rs", "perfy-win/src/token.rs"],
        "the group flags of the privileged-account rule outside its one copy"
    );
    for (file, call) in [
        (
            "perfy-collector/src/doctor.rs",
            "perfy_win::token::is_privileged(",
        ),
        (
            "perfy/src/ui/local.rs",
            "perfy_win::token::process_is_privileged(",
        ),
        (
            "perfy-probe/src/main.rs",
            "perfy_win::token::process_is_privileged(",
        ),
    ] {
        let text = process_scan::production(&process_scan::read(&root.join(file)));
        assert!(text.contains(call), "{file} does not call {call}");
    }
}

/// The fixture's store moved back to schema version 0 (what a failed schema step leaves) with a recorded exit of
/// cause `migrate`.
fn failed_migration(dir: &TestDir) -> std::path::PathBuf {
    let db = fixture(dir, false);
    open(&db, Access::ReadWrite)
        .expect("open")
        .execute_batch("ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group; DROP TABLE system_event; PRAGMA user_version = 0;")
        .expect("older store");
    let now = Timestamp::from_secs(NOW);
    crate::exits::record(
        db.parent().expect("data dir"),
        crate::exits::Cause::Migrate,
        Timestamp::from_micros(now.micros() - 60_000_000),
    )
    .expect("record");
    db
}

/// The fixture's store as a store of schema v2 whose quarantine table does not read (its page zeroed).
pub(crate) fn damaged_v2_quarantine(db: &std::path::Path) {
    let conn = open(db, Access::ReadWrite).expect("open");
    conn.execute_batch(
        "ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; \
         ALTER TABLE quarantine DROP COLUMN sample_group; PRAGMA user_version = 2;",
    )
    .expect("v2 store");
    let (page, size): (u32, u32) = conn
        .query_row(
            "SELECT rootpage, (SELECT page_size FROM pragma_page_size) FROM sqlite_schema WHERE name = 'quarantine'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("root page");
    drop(conn);
    let (page, size) = (page as usize, size as usize);
    let mut file = std::fs::read(db).expect("read");
    file[(page - 1) * size..page * size].fill(0);
    std::fs::write(db, file).expect("write");
}

/// BC-3976: `doctor` checks every other table of a store whose damaged quarantine an upgrade set aside. It explains the
/// table, which is no problem of its own, and says that the other data are not affected only when that check is ok; a
/// damaged row of another table is a problem, which the check of the whole file does not reach.
#[test]
fn a_quarantine_set_aside_by_an_upgrade_is_explained_and_hides_no_other_damage() {
    let dir = TestDir::new("doctor-set-aside");
    let db = fixture(&dir, false);
    let marker = [0xD7, 1, 0xD7, 2, 0xD7, 3, 0xD7, 4];
    open(&db, Access::ReadWrite)
        .expect("open")
        .execute(
            "INSERT INTO stage (id, t0, t1, data) VALUES (900, 1, 2, ?1)",
            [marker.as_slice()],
        )
        .expect("stage row");
    damaged_v2_quarantine(&db);
    perfy_store::migrate::migrate_schema(&db).expect("the step to v3");
    let read = || {
        let r = gather(&db, sources(false), Timestamp::from_secs(NOW));
        let text = render(&r);
        let line = text
            .lines()
            .find(|l| l.starts_with("  quarantine: "))
            .unwrap_or_default()
            .to_owned();
        (
            problems(&r),
            line.contains("in the store as quarantine_damaged") && !line.contains(" \u{20}\u{20}"),
            line.contains("the other data are not affected"),
        )
    };
    let sound = read();
    // The type of the row's data, the byte before its `t1` (one byte): a blob read as a text.
    let mut file = std::fs::read(&db).expect("read");
    let at = file
        .windows(marker.len())
        .position(|w| w == marker)
        .expect("the stage row");
    assert_eq!(file[at - 2], 12 + 2 * marker.len() as u8);
    file[at - 2] ^= 1;
    std::fs::write(&db, file).expect("write");
    assert_eq!(
        (sound, read()),
        (
            (Vec::new(), true, true),
            (
                vec!["store: quick_check found 1 problem(s)".to_owned()],
                true,
                false
            )
        )
    );
}

/// Freeze review I4 (BC-821): the migration problem reads as one sentence, without the run of spaces a lost
/// line continuation left in it.
#[test]
fn a_failed_schema_migration_is_one_readable_problem() {
    let dir = TestDir::new("doctor-migrate-text");
    let db = failed_migration(&dir);
    let r = gather(&db, Vec::new(), Timestamp::from_secs(NOW));
    let p: Vec<String> = problems(&r)
        .into_iter()
        .filter(|p| p.contains(crate::host::MIGRATE_FAILED))
        .collect();
    assert_eq!(p.len(), 1, "{:?}", problems(&r));
    assert!(
        p.iter()
            .all(|p| p.contains("until it succeeds (the collector log") && !p.contains("  ")),
        "{p:?}"
    );
}

/// Freeze review I3: a recorded migrate exit is the migration problem only while the store does not open because
/// of its older schema; a store that fails to open for another reason (here a file that is not a database)
/// reports that failure alone.
#[test]
fn a_migrate_exit_is_not_reported_for_another_open_failure() {
    let dir = TestDir::new("doctor-migrate-other");
    let db = failed_migration(&dir);
    std::fs::write(&db, b"not a database at all, just text").expect("overwrite");
    let r = gather(&db, Vec::new(), Timestamp::from_secs(NOW));
    let p = problems(&r);
    assert_eq!(
        (
            p.iter()
                .filter(|p| p.contains(crate::host::MIGRATE_FAILED))
                .count(),
            p.iter()
                .filter(|p| p.starts_with("store: cannot open the database"))
                .count()
        ),
        (0, 1),
        "{p:?}"
    );
}

/// Item 557 (BC-977): the spans of stored rows that do not decode leave the gap parts that no record explains, split
/// around them, and keep those a record explains (a sleep held no data either way).
#[test]
fn gap_parts_leave_out_only_the_unexplained_time_of_rows_that_do_not_decode() {
    let s = |x: i64| Timestamp::from_secs(x);
    let part = |from: i64, to: i64, cause: GapCause| GapPart {
        from: s(from),
        to: s(to),
        cause,
    };
    let unread = crate::advice_reads::UnreadSpan {
        from: 100_000_000,
        to: 200_000_000,
        cause: "self.cpu.time: the block of ... does not decode (bad checksum)".into(),
        quarantined: false,
        block: (100_000_000, 200_000_000),
        past_bound: false,
    };
    let parts = vec![
        part(50, 250, GapCause::Unknown),
        part(300, 400, GapCause::Unknown),
        part(120, 150, GapCause::Suspend),
        part(150, 180, GapCause::Unknown),
    ];
    assert_eq!(
        without_unread(parts, std::slice::from_ref(&unread), 1_500_000),
        [
            part(50, 100, GapCause::Unknown),
            part(200, 250, GapCause::Unknown),
            part(300, 400, GapCause::Unknown),
            part(120, 150, GapCause::Suspend),
        ]
    );
    assert_eq!(
        without_unread(vec![part(1, 2, GapCause::Unknown)], &[], 1_500_000),
        [part(1, 2, GapCause::Unknown)]
    );
    // Review 557-correctness-3: on the 1 s tier the gap starts at the last tick read, one period before the block; that
    // second is no time without data. A longer piece stays.
    assert_eq!(
        without_unread(
            vec![
                part(99, 200, GapCause::Unknown),
                part(90, 100, GapCause::Unknown)
            ],
            std::slice::from_ref(&unread),
            1_500_000
        ),
        [part(90, 100, GapCause::Unknown)]
    );
}
