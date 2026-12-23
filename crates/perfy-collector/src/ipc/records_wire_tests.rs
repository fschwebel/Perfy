//! `QueryRecords` against a real store (DEC-251): each group's record follows the last change of its own component,
//! read from the inventory change events the writer stores, and a series outside the catalogue is refused.

use super::*;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::units::{Resolution, Unit};
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use perfy_wire::records::RecordGroup;

/// A minute boundary (2026-10-04).
const T0: i64 = 1_791_099_960;

fn snapshot(db: &Path, secs: i64, items: &[(&str, &str)]) {
    let mut conn = open(db, Access::ReadWrite).expect("open");
    let snapshot = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(secs),
        items
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
            .collect(),
    )
    .expect("snapshot");
    perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
}

fn desc(metric: &str) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::BytePerSecond,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    }
}

/// A store with two 1 Hz series over 20 minutes from [`T0`]: a drive rate at 1 000 for 10 minutes, then 50; a network
/// rate at 10 with 500 in minute 5. The inventory changes the drive's model and an adapter's alias at minute 10.
fn store(dir: &TestDir) -> (std::path::PathBuf, SeriesId, SeriesId) {
    let db = dir.join("perfy.db");
    let drive = [("disk.0.model", "Drive Alpha"), ("net.0.alias", "Ethernet")];
    let swapped = [("disk.0.model", "Drive Bravo"), ("net.0.alias", "LAN")];
    snapshot(&db, T0, &drive);
    snapshot(&db, T0 + 600, &swapped);
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let disk = w
        .register_series(
            &desc("disk.read.bytes"),
            GroupId(1),
            Timestamp::from_secs(T0),
        )
        .expect("series");
    let net = w
        .register_series(&desc("net.rx"), GroupId(1), Timestamp::from_secs(T0))
        .expect("series");
    let sample = |v: f64| Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    };
    for s in 0..1200 {
        let d = if s < 600 { 1000.0 } else { 50.0 };
        let n = if (300..360).contains(&s) { 500.0 } else { 10.0 };
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(T0 + s),
            samples: vec![(disk, sample(d)), (net, sample(n))],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    (db, disk, net)
}

fn group(component: Component, ids: &[SeriesId]) -> RecordGroup {
    RecordGroup {
        component,
        ids: ids.to_vec(),
    }
}

#[test]
fn each_group_has_the_record_of_its_component_since_its_last_change() {
    let dir = TestDir::new("records-wire");
    let (db, disk, net) = store(&dir);
    let shared = Arc::new(SharedOpenBlock::new());
    let q = RecordsQuery {
        groups: vec![
            group(Component::Drives, &[disk]),
            group(Component::NetworkAdapters, &[net]),
            group(Component::ProcessorAndGraphics, &[disk]),
        ],
    };
    let now = Timestamp::from_secs(T0 + 1200);
    let r = records(&db, &shared, &q, now, &crate::logging::null()).expect("records");
    let changed = Timestamp::from_secs(T0 + 600);
    assert_eq!(
        r.groups,
        [
            // The drive changed at minute 10: only the 50 after it.
            GroupRecord {
                since: Some(changed),
                record: Some(MinuteRecord {
                    at: changed,
                    mean: 50.0
                }),
            },
            // An adapter's alias is not the adapter: no change, the whole history.
            GroupRecord {
                since: None,
                record: Some(MinuteRecord {
                    at: Timestamp::from_secs(T0 + 300),
                    mean: 500.0,
                }),
            },
            // The processor and graphics never changed: the drive series over its whole history.
            GroupRecord {
                since: None,
                record: Some(MinuteRecord {
                    at: Timestamp::from_secs(T0),
                    mean: 1000.0,
                }),
            },
        ]
    );
    // The reply encodes (a record is never before its change).
    perfy_wire::ui::ServerMessage::Reply {
        req_id: 1,
        reply: perfy_wire::ui::Reply::Records(r),
    }
    .to_payload()
    .expect("encodes");
}

/// A clock before the data, or a clock that cannot be a query's (before 2000), gives no record and no error.
#[test]
fn a_clock_before_the_data_gives_no_record() {
    let dir = TestDir::new("records-wire-clock");
    let (db, disk, _) = store(&dir);
    let shared = Arc::new(SharedOpenBlock::new());
    let q = RecordsQuery {
        groups: vec![group(Component::Drives, &[disk])],
    };
    for now in [
        Timestamp::from_secs(T0 - 60),
        Timestamp::from_micros(i64::MIN),
    ] {
        let r = records(&db, &shared, &q, now, &crate::logging::null()).expect("records");
        assert_eq!(
            r.groups,
            [GroupRecord {
                since: None,
                record: None
            }],
            "{now:?}"
        );
    }
}

#[test]
fn a_series_outside_the_catalogue_is_refused() {
    let dir = TestDir::new("records-wire-unknown");
    let (db, disk, _) = store(&dir);
    let shared = Arc::new(SharedOpenBlock::new());
    let q = RecordsQuery {
        groups: vec![group(Component::Drives, &[disk, SeriesId(9_999)])],
    };
    let refusal = records(
        &db,
        &shared,
        &q,
        Timestamp::from_secs(T0 + 1200),
        &crate::logging::null(),
    )
    .expect_err("refused");
    assert_eq!(refusal.0, ErrorCode::UnknownSeries, "{}", refusal.1);
}

/// R479-F3: one group whose minutes cannot be read (here a series whose sample group is gone) gets no record and a
/// warning in the log; the other groups are answered, and so is that group's change.
#[test]
fn a_group_that_cannot_be_read_gets_no_record_and_the_others_are_answered() {
    let dir = TestDir::new("records-wire-one-fails");
    let (db, disk, net) = store(&dir);
    let conn = open(&db, Access::ReadWrite).expect("open");
    conn.execute_batch("PRAGMA foreign_keys = OFF")
        .expect("foreign keys off");
    conn.execute(
        "UPDATE series SET sample_group = 999 WHERE id = ?1",
        [i64::from(disk.0)],
    )
    .expect("a series without its group");
    drop(conn);
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Warn);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Warn,
        false,
    );
    let shared = Arc::new(SharedOpenBlock::new());
    let q = RecordsQuery {
        groups: vec![
            group(Component::Drives, &[disk]),
            group(Component::NetworkAdapters, &[net]),
        ],
    };
    let r = records(&db, &shared, &q, Timestamp::from_secs(T0 + 1200), &log).expect("records");
    assert_eq!(
        r.groups,
        [
            GroupRecord {
                since: Some(Timestamp::from_secs(T0 + 600)),
                record: None,
            },
            GroupRecord {
                since: None,
                record: Some(MinuteRecord {
                    at: Timestamp::from_secs(T0 + 300),
                    mean: 500.0,
                }),
            },
        ]
    );
    let lines = memory.lines();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("the record of a group of 1 series was not read"))
            .count(),
        1,
        "{lines:?}"
    );
}

/// R479-F3: a read stopped by the request's time-out is the request's error, not a group without a record.
#[test]
fn a_timed_out_read_is_the_requests_error() {
    let dir = TestDir::new("records-wire-interrupted");
    let (db, disk, _) = store(&dir);
    let shared = Arc::new(SharedOpenBlock::new());
    let q = RecordsQuery {
        groups: vec![group(Component::Drives, &[disk])],
    };
    let job = perfy_store::interrupt::Interrupt::new();
    job.interrupt();
    let answer = perfy_store::interrupt::scope(&job, || {
        records(
            &db,
            &shared,
            &q,
            Timestamp::from_secs(T0 + 1200),
            &crate::logging::null(),
        )
    });
    assert!(answer.is_err(), "{answer:?}");
}
