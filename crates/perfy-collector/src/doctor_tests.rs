//! The doctor report on fixture databases: a golden of the rendered report (volatile values redacted) and the
//! problem rules.

use super::*;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::inventory::Item;
use perfy_model::metrics;
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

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
    assert_eq!(r.gaps.0[0].1, GapCause::Suspend);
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
        self_cost: Some(SelfCostFacts {
            cpu: Some((0.018, 0.030, 600)),
            working_set: None,
            private_bytes: Some(120e6),
            handles: None,
            threads: None,
            relabel: None,
        }),
        gaps: (Vec::new(), 0),
        last_sample: None,
        events: Vec::new(),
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
        p.iter().any(|l| l.contains("private bytes 120.0 MB")),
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
            RuntimeState::Audited("32.0.31041.3013".to_owned()),
        ),
        (
            "atiadlxx.dll".to_owned(),
            RuntimeState::Unaudited("32.0.31100.1000".to_owned()),
        ),
    ];
    let text = render(&r);
    assert!(
        text.contains("amdadlx64.dll: 32.0.31041.3013, the audited build"),
        "{text}"
    );
    assert!(
        text.contains("atiadlxx.dll: 32.0.31100.1000, within the version window (signer not checked here): NOT THE AUDITED BUILD"),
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

/// This machine (hw tier): both runtimes are the audited build, or a newer build of the window (printed).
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

/// SG5-F08 (N3-SG5R-01): the rule follows the device's DACL `D:P(A;;GA;;;SY)(A;;GA;;;BA)`: SYSTEM and an enabled
/// Administrators group are privileged. A filtered (deny-only) Administrators group, a standard account, a service
/// account and an elevated token without the Administrators group (here an elevated Backup Operators token) are
/// not: the device refuses them, so their open still answers the question.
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

/// The fixture's store moved back to schema version 0 (what a failed schema step leaves) with a recorded exit of
/// cause `migrate`.
fn failed_migration(dir: &TestDir) -> std::path::PathBuf {
    let db = fixture(dir, false);
    open(&db, Access::ReadWrite)
        .expect("open")
        .execute_batch("PRAGMA user_version = 0;")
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
