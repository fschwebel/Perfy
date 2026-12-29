//! Test support shared by the writer, seal, reader and recovery tests: catalogue fixtures, frames, a naive
//! oracle of accepted samples, and a dump of everything the store holds (sealed rows and open block).

use crate::chunk::{ChunkSample, decode_chunk};
use crate::db::{Access, open};
use crate::ticks::decode_ticks;
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::time::Timestamp;
use perfy_model::units::{Quantized, Resolution, Unit};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::Path;

pub const SECOND: i64 = 1_000_000;
pub const HOUR: i64 = 3600 * SECOND;
pub const DAY: i64 = 24 * HOUR;
/// A UTC midnight (2024-10-04) used as the time origin of the tests.
pub const BASE: i64 = 20_000 * DAY;

pub fn ts(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

/// A gauge series named `metric` with an LSB of `lsb`.
pub fn desc(metric: &str, lsb: f64) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::cpu_package(0),
            source: SourceName::new("test").expect("source"),
        },
        unit: Unit::Ratio,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(lsb).expect("resolution"),
        counter_bits: None,
    }
}

/// The groups of the fixture: (id, period). Group 1: 1 Hz; group 2: 0.5 Hz (daily blocks); group 3: 2 Hz.
pub const GROUPS: [(u16, i64); 3] = [(1, SECOND), (2, 2 * SECOND), (3, SECOND / 2)];

/// Series per fixture group, with an LSB of 1.
pub const SERIES_PER_GROUP: usize = 3;

/// Opens (or resumes) the fixture database in `dir` and registers its groups and series. Returns the
/// writer and the series of each group.
pub fn fixture(dir: &Path, policy: StagePolicy) -> (Writer, BTreeMap<GroupId, Vec<SeriesId>>) {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    // keeps FULL: the caller chooses: a test of content calls no_flush after fixture.
    let mut w = Writer::resume(conn, policy).expect("resume");
    let mut series = BTreeMap::new();
    for (g, period) in GROUPS {
        w.register_group(GroupId(g), &format!("g{g}"), period)
            .expect("group");
        let ids = (0..SERIES_PER_GROUP)
            .map(|i| {
                w.register_series(&desc(&format!("g{g}.s{i}"), 1.0), GroupId(g), ts(BASE))
                    .expect("series")
            })
            .collect();
        series.insert(GroupId(g), ids);
    }
    (w, series)
}

/// Commits on `conn` no longer wait for the disk: `synchronous=OFF` in place of the store's `FULL` (BC-3334). For
/// the tests that write a store to check what it holds, whose time is otherwise mostly the wait for the flush of
/// each commit. The commits, the rows and what a reader sees stay the same; a crashed or killed test process loses
/// nothing it committed either way (the operating system keeps the written pages), only a power loss would. It is
/// opt-in per test, called after the writer is made: [`fixture`] also makes the crash matrix's template and the
/// kill harness's child writer, and the tests of durability (a crash, a kill, a restart after one) keep `FULL`.
pub fn no_flush_conn(conn: &Connection) {
    conn.pragma_update(None, "synchronous", "OFF")
        .expect("synchronous");
}

/// [`no_flush_conn`] on the connection of `w`.
pub fn no_flush(w: &Writer) {
    no_flush_conn(w.connection());
}

/// Makes every COMMIT of a transaction that inserts into or updates one of `tables` on `conn` fail while the
/// transaction stays open, as SQLite leaves it after a failed COMMIT: TEMP triggers (enabled on this connection
/// only) add a row that breaks a deferred foreign key, which SQLite checks at COMMIT.
pub fn fail_commits_writing(conn: &Connection, tables: &[&str]) {
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
        true,
    )
    .expect("triggers on");
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS commit_parent (id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS commit_child (parent INTEGER \
         REFERENCES commit_parent (id) DEFERRABLE INITIALLY DEFERRED);",
    )
    .expect("temp tables");
    for table in tables {
        for op in ["INSERT", "UPDATE"] {
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS fail_{op}_{table} AFTER {op} ON main.{table} \
                 BEGIN INSERT INTO commit_child (parent) VALUES (1); END;"
            ))
            .expect("temp trigger");
        }
    }
}

pub fn frame(
    group: GroupId,
    tick: i64,
    samples: &[(SeriesId, Option<f64>, SampleFlags)],
) -> GroupFrame {
    GroupFrame {
        group,
        tick: ts(tick),
        samples: samples
            .iter()
            .map(|(id, value, flags)| {
                (
                    *id,
                    Sample {
                        value: *value,
                        flags: *flags,
                    },
                )
            })
            .collect(),
    }
}

/// Per group, the stored ticks with the samples that are valid or flagged (invalid unflagged samples are
/// left out, so a missing chunk and an all-invalid chunk compare equal).
pub type Stored = BTreeMap<GroupId, Vec<(Timestamp, BTreeMap<SeriesId, ChunkSample>)>>;

const UNSET: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

fn push_tick(
    out: &mut Stored,
    group: GroupId,
    tick: Timestamp,
    samples: BTreeMap<SeriesId, ChunkSample>,
) {
    out.entry(group).or_default().push((tick, samples));
}

/// Everything the store holds: every sealed block (decoded from the database) followed by the open block.
pub fn stored(w: &Writer) -> Stored {
    let conn = w.connection();
    let mut out = Stored::new();
    let blocks: Vec<(i64, i64, Vec<u8>)> = {
        let mut st = conn
            .prepare("SELECT sample_group, block_start, data FROM raw_ticks ORDER BY sample_group, block_start")
            .expect("prepare");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    for (group, start, blob) in blocks {
        let group = GroupId(u16::try_from(group).expect("group id"));
        let ticks = decode_ticks(&blob).expect("ticks blob");
        let mut columns: BTreeMap<SeriesId, Vec<ChunkSample>> = BTreeMap::new();
        let mut st = conn
            .prepare(
                "SELECT c.series, c.data FROM raw_chunk c JOIN series s ON s.id = c.series \
                 WHERE s.sample_group = ?1 AND c.block_start = ?2",
            )
            .expect("prepare");
        let chunks: Vec<(u32, Vec<u8>)> = st
            .query_map((i64::from(group.0), start), |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        for (series, blob) in chunks {
            let samples = decode_chunk(&blob).expect("chunk blob");
            assert_eq!(samples.len(), ticks.len(), "chunk and ticks of one block");
            columns.insert(SeriesId(series), samples);
        }
        for (i, tick) in ticks.iter().enumerate() {
            let samples = columns
                .iter()
                .map(|(id, c)| (*id, c[i]))
                .filter(|(_, s)| *s != UNSET)
                .collect();
            push_tick(&mut out, group, *tick, samples);
        }
    }
    for group in w.block().group_ids() {
        let (ticks, columns) = w.block().group(group).expect("group");
        let columns: Vec<(SeriesId, Vec<ChunkSample>)> =
            columns.iter().map(|(id, c)| (*id, c.to_vec())).collect();
        for (i, tick) in ticks.iter().enumerate() {
            let samples = columns
                .iter()
                .map(|(id, c)| (*id, c[i]))
                .filter(|(_, s)| *s != UNSET)
                .collect();
            push_tick(&mut out, group, *tick, samples);
        }
    }
    out
}

/// The first tick at which `a` and `b` differ, as a short text: its group, its index, each side's tick count and
/// each side's tick and samples there; `None` when they hold the same ticks. A store of a day prints megabytes, so
/// a test asserts on this instead of on the stores themselves.
pub fn first_difference(a: &Stored, b: &Stored) -> Option<String> {
    let groups: std::collections::BTreeSet<GroupId> = a.keys().chain(b.keys()).copied().collect();
    groups.into_iter().find_map(|group| {
        let (x, y) = (
            a.get(&group).map_or(&[][..], Vec::as_slice),
            b.get(&group).map_or(&[][..], Vec::as_slice),
        );
        (0..x.len().max(y.len()))
            .find(|i| x.get(*i) != y.get(*i))
            .map(|i| {
                format!(
                    "group {}, tick {i} of {} against {}: {:?} against {:?}",
                    group.0,
                    x.len(),
                    y.len(),
                    x.get(i),
                    y.get(i)
                )
            })
    })
}

/// Per series, the first and the last tick of `data` at which it has a sample (valid or flagged).
pub fn spans_of(data: &Stored) -> BTreeMap<SeriesId, (Timestamp, Timestamp)> {
    let mut spans: BTreeMap<SeriesId, (Timestamp, Timestamp)> = BTreeMap::new();
    for ticks in data.values() {
        for (tick, samples) in ticks {
            for id in samples.keys() {
                spans
                    .entry(*id)
                    .and_modify(|(_, last)| *last = *tick)
                    .or_insert((*tick, *tick));
            }
        }
    }
    spans
}

/// The spans stored in the catalogue (`series.first_ts` and `last_ts`), for the series that have one.
pub fn stored_spans(conn: &Connection) -> BTreeMap<SeriesId, (Timestamp, Timestamp)> {
    crate::catalogue::load(conn)
        .expect("catalogue")
        .into_iter()
        .filter_map(|e| Some((e.id, (e.first_ts?, e.last_ts?))))
        .collect()
}

/// The naive oracle: frames accepted in order (a tick must be after the group's last accepted tick), with
/// values quantized at an LSB of 1.
#[derive(Debug, Default, Clone)]
pub struct Oracle {
    pub data: Stored,
}

impl Oracle {
    /// Records a frame the writer is expected to accept; returns false if the oracle refuses it.
    pub fn accept(&mut self, frame: &GroupFrame) -> bool {
        let ticks = self.data.entry(frame.group).or_default();
        if ticks.last().is_some_and(|(last, _)| *last >= frame.tick) {
            return false;
        }
        let one = Resolution::new(1.0).expect("lsb");
        let samples = frame
            .samples
            .iter()
            .map(|(id, s)| {
                let stored = match s.value.map(|v| one.quantize(v)) {
                    Some(Quantized::Value(q)) => ChunkSample {
                        value: Some(q),
                        flags: s.flags,
                    },
                    Some(Quantized::Clamped(q)) => ChunkSample {
                        value: Some(q),
                        flags: s.flags.with(SampleFlags::CLAMPED),
                    },
                    Some(Quantized::Invalid) | None => ChunkSample {
                        value: None,
                        flags: s.flags,
                    },
                };
                (*id, stored)
            })
            .filter(|(_, s)| *s != UNSET)
            .collect();
        ticks.push((frame.tick, samples));
        true
    }
}

/// A random frame for `group`: some series present, values small integers, some invalid or flagged.
pub fn random_frame(
    rng: &mut perfy_testkit::Rng,
    group: GroupId,
    tick: i64,
    series: &[SeriesId],
) -> GroupFrame {
    let mut samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = Vec::new();
    for id in series {
        if !rng.chance(0.85) {
            continue;
        }
        let value = (!rng.chance(0.1)).then(|| rng.range_i64(-1000, 1000) as f64);
        let flags = if rng.chance(0.05) {
            SampleFlags::STALE
        } else {
            SampleFlags::NONE
        };
        samples.push((*id, value, flags));
    }
    frame(group, tick, &samples)
}

/// Item 529: what makes a store of this build a file of schema v2: the `quarantine` columns v3 added, dropped. SQLite
/// then holds the table text of v2 again (`db::tests::open_older_checks_the_objects_of_the_files_own_version`).
pub const V3_COLUMNS_DROPPED: &str = "ALTER TABLE quarantine DROP COLUMN block_end; \
     ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group;";

/// Makes the store of `conn`, created by this build, a file of the older schema `version` (0, 1 or 2): the objects that
/// the later schemas added are dropped (the `quarantine` columns of v3, item 529; the `system_event` table of v2,
/// G-01) and `user_version` is set, so that the file has exactly the objects of its version.
pub fn make_older(conn: &Connection, version: i64) {
    conn.execute_batch(V3_COLUMNS_DROPPED)
        .expect("the objects of v2");
    if version < 2 {
        conn.execute_batch("DROP TABLE system_event;")
            .expect("the objects of v1");
    }
    conn.pragma_update(None, "user_version", version)
        .expect("an older version");
}

/// Every row of the tables the job writes or deletes, for comparisons.
pub fn dump(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT 'rollup', level, series, day, hex(data) FROM rollup ORDER BY level, series, day",
        "SELECT 'chunk', series, block_start, valid_count, min_value, max_value, hex(data) FROM raw_chunk \
         ORDER BY series, block_start",
        "SELECT 'ticks', sample_group, block_start, tick_count, hex(data) FROM raw_ticks \
         ORDER BY sample_group, block_start",
        "SELECT 'job', name, done_until FROM job_state WHERE name != 'writer/epoch' ORDER BY name",
        "SELECT 'label_rollup', level, day, hex(data) FROM label_rollup ORDER BY level, day",
    ] {
        let mut st = conn.prepare(sql).expect("prepare");
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|v| v.join("|"))
            })
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        out.extend(rows);
    }
    out.extend(dump_procs(conn));
    out
}

/// One process row of a test section: PID, CreateTime, parent PID, image name, CPU time (100 ns), private
/// bytes and I/O read bytes.
pub type TestRow = (u64, i64, u64, &'static str, i64, u64, u64);

/// A process section of `group` at `tick` with `rows`; working set = private bytes, no write I/O.
pub fn proc_section(
    group: GroupId,
    tick: i64,
    rows: &[TestRow],
) -> perfy_model::process::ProcessSection {
    use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
    ProcessSection {
        group,
        tick: ts(tick),
        activity: Activity::Unknown,
        data: ProcessTick {
            rows: rows
                .iter()
                .map(
                    |&(pid, create_time, parent_pid, image, cpu, private, read)| ProcessRow {
                        pid,
                        create_time,
                        parent_pid,
                        image: std::sync::Arc::from(image),
                        cpu_time: Some(cpu),
                        working_set: private,
                        private_bytes: private,
                        io_read_bytes: Some(read),
                        io_write_bytes: None,
                        threads: 1,
                        max_thread_busy: None,
                        busiest_thread_id: None,
                        saturated_threads: 0,
                        gpu: None,
                        session: None,
                        in_run: false,
                        run_render: false,
                    },
                )
                .collect(),
            other: OtherBucket {
                processes: 100,
                ..OtherBucket::default()
            },
            foreground: None,
        },
    }
}

/// The process rows of the jobs fixtures at `tick`: `cargo.exe` restarted every day and `rustc.exe`, its child,
/// restarted every five days.
pub fn daily_rows(tick: i64) -> [TestRow; 2] {
    let day = tick.div_euclid(DAY);
    let s = tick.div_euclid(SECOND);
    [
        (
            500,
            day * 10,
            4,
            "cargo.exe",
            s.rem_euclid(7) * 156_250,
            64 << 20,
            4096,
        ),
        (
            501,
            day.div_euclid(5) * 50 + 1,
            500,
            "rustc.exe",
            1_000_000,
            ((s.rem_euclid(3) + 1) as u64) << 20,
            0,
        ),
    ]
}

/// Every process row the jobs write or delete, for comparisons.
pub fn dump_procs(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT 'proc_block', sample_group, block_start, tick_count, row_count, hex(data) FROM proc_block \
         ORDER BY sample_group, block_start",
        "SELECT 'proc_instance', id, pid, create_time, image, parent_pid, parent, first_ts, last_ts \
         FROM proc_instance ORDER BY id",
        "SELECT 'proc_day', day, image, instances, rows, cpu_time, cpu_time_max, private_max, working_set_max, \
         io_bytes FROM proc_day ORDER BY day, image",
    ] {
        let mut st = conn.prepare(sql).expect("prepare");
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|v| v.join("|"))
            })
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        out.extend(rows);
    }
    out
}

/// Every row of the history tables the history-tier retention deletes or keeps (#87), for comparisons.
pub fn dump_history(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT 'event', id, ts, kind, hex(data) FROM event ORDER BY id",
        "SELECT 'episode', id, start_ts, end_ts, hex(top) FROM episode ORDER BY id",
        "SELECT 'workload_session', id, start_ts, end_ts, hex(summary) FROM workload_session ORDER BY id",
        "SELECT 'inventory_snapshot', id, ts, hex(data) FROM inventory_snapshot ORDER BY id",
        "SELECT 'quarantine', id, ts, origin, origin_id FROM quarantine ORDER BY id",
        "SELECT 'session', id, start_ts, end_ts FROM session ORDER BY id",
        "SELECT 'proc_image', id, name FROM proc_image ORDER BY id",
    ] {
        let mut st = conn.prepare(sql).expect("prepare");
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|v| v.join("|"))
            })
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        out.extend(rows);
    }
    out
}

/// The `labels` sample group (storage.md §4: id 10, 1 s), as the collector registers it.
pub const LABEL_GROUP: GroupId = GroupId(10);

/// The resource kinds of the classifier's label series (`perfy_analyze::record::suffix`), in its order.
pub const LABEL_KINDS: [&str; 9] = [
    "cpu_all", "cpu_1t", "mem", "commit", "mem_bw", "gpu", "vram", "disk", "net",
];

/// One label series: its metric, entity and LSB.
#[derive(Debug, Clone)]
pub struct LabelDef {
    pub metric: String,
    pub entity: EntityKey,
    pub lsb: f64,
}

impl LabelDef {
    pub fn new(metric: &str, entity: EntityKey, lsb: f64) -> LabelDef {
        LabelDef {
            metric: metric.to_owned(),
            entity,
            lsb,
        }
    }

    pub fn desc(&self) -> SeriesDesc {
        SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(&self.metric).expect("metric"),
                entity: self.entity.clone(),
                source: SourceName::new("analytics").expect("source"),
            },
            unit: Unit::Count,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(self.lsb).expect("resolution"),
            counter_bits: None,
        }
    }
}

/// The entity a resource kind of [`LABEL_KINDS`] is stored on: the CPU package, the memory, one GPU, one disk and
/// one network interface.
pub fn label_entity(kind: &str) -> EntityKey {
    match kind {
        "cpu_all" | "cpu_1t" => EntityKey::cpu_package(0),
        "mem" | "commit" | "mem_bw" => EntityKey::memory(),
        "gpu" | "vram" => EntityKey::gpu("PCI\\VEN_ABCD&DEV_0001").expect("gpu"),
        "disk" => EntityKey::disk("Example SSD", "SERIAL0042").expect("disk"),
        _ => EntityKey::net("{9f8e7d6c-5b4a-4321-8fed-cba987654321}").expect("net"),
    }
}

/// The classifier's 26 label series of a PC with one GPU, one disk and one network interface, in the order
/// `perfy_analyze::record::series` gives them: the 7 of the system, a score and a role per resource of
/// [`LABEL_KINDS`], and the CPU_ALL run's reference clock (analytics.md §11.1).
pub fn classifier_labels() -> Vec<LabelDef> {
    let mut out: Vec<LabelDef> = [
        ("label.state", 1.0),
        ("label.workload", 1.0),
        ("label.reason", 1.0),
        ("label.confidence", 1e-3),
        ("label.headroom", 1e-3),
        ("label.tags", 1.0),
        ("label.version", 1.0),
    ]
    .into_iter()
    .map(|(m, lsb)| LabelDef::new(m, EntityKey::system(), lsb))
    .collect();
    for kind in LABEL_KINDS {
        let entity = label_entity(kind);
        out.push(LabelDef::new(
            &format!("label.score.{kind}"),
            entity.clone(),
            1e-3,
        ));
        out.push(LabelDef::new(&format!("label.role.{kind}"), entity, 1.0));
    }
    out.push(LabelDef::new(
        "label.clock.reference",
        EntityKey::cpu_package(0),
        5e5,
    ));
    out
}

/// Registers `defs` in `group` (registered first, at 1 s); returns their ids in the same order.
pub fn register_labels(w: &mut Writer, group: GroupId, defs: &[LabelDef]) -> Vec<SeriesId> {
    w.register_group(group, &format!("labels {}", group.0), SECOND)
        .expect("group");
    defs.iter()
        .map(|d| {
            w.register_series(&d.desc(), group, ts(BASE))
                .expect("series")
        })
        .collect()
}

/// What a stretch of [`LabelGen`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Idle,
    Office,
    Build,
    Game,
    Media,
    Ai,
    Vr,
}

/// Real-looking per-second labels of [`classifier_labels`]: stretches of 2 to 90 minutes of idle time, office
/// work, a build, a game, a video, a local AI model and VR, with the classifier's state, workload and reason codes,
/// a confidence, scores that follow the roles, a dominant resource that changes now and then, and tags that come
/// and go (the overlaps' `air_link` and `ecore_misplaced` among them).
pub struct LabelGen {
    rng: perfy_testkit::Rng,
    activity: Activity,
    /// Seconds left in the stretch.
    left: u32,
    /// Seconds since the stretch began.
    run: u32,
    scores: [f64; 9],
}

impl LabelGen {
    pub fn new(seed: u64) -> LabelGen {
        LabelGen {
            rng: perfy_testkit::Rng::new(seed),
            activity: Activity::Idle,
            left: 0,
            run: 0,
            scores: [0.1; 9],
        }
    }

    fn next_stretch(&mut self) {
        const WEIGHTS: [(Activity, u64); 7] = [
            (Activity::Idle, 30),
            (Activity::Office, 25),
            (Activity::Build, 12),
            (Activity::Game, 15),
            (Activity::Media, 10),
            (Activity::Ai, 5),
            (Activity::Vr, 3),
        ];
        let mut pick = self.rng.below(100);
        self.activity = Activity::Idle;
        for (a, w) in WEIGHTS {
            if pick < w {
                self.activity = a;
                break;
            }
            pick -= w;
        }
        self.left = 60 * self.rng.range_i64(2, 90) as u32;
        self.run = 0;
    }

    /// The values of the next second in the order of [`classifier_labels`] (SI units; `None`: no value).
    pub fn next_second(&mut self) -> Vec<Option<f64>> {
        if self.left == 0 {
            self.next_stretch();
        }
        self.left -= 1;
        self.run += 1;
        let (cpu_all, cpu_1t, mem, commit, mem_bw, gpu, vram, disk, net) =
            (0, 1, 2, 3, 4, 5, 6, 7, 8);
        let r = &mut self.rng;
        let pick =
            |r: &mut perfy_testkit::Rng, p: f64, a: u8, b: u8| if r.chance(p) { a } else { b };
        let mut on: Vec<usize> = Vec::new();
        let mut tags = 0u64;
        let tag = |r: &mut perfy_testkit::Rng, bit: u8, p: f64| -> u64 {
            if r.chance(p) { 1 << bit } else { 0 }
        };
        let (state, workload, dominant): (u8, Option<u8>, Option<usize>) = match self.activity {
            Activity::Idle => {
                if r.chance(0.05) {
                    on.push(mem);
                }
                tags |= tag(r, 8, 0.02);
                (1, None, None)
            }
            Activity::Office => {
                if r.chance(0.3) {
                    on.push(cpu_1t);
                }
                if r.chance(0.1) {
                    on.push(net);
                }
                (pick(r, 0.9, 3, 1), r.chance(0.5).then_some(7), None)
            }
            Activity::Build => {
                for (k, p) in [(mem, 0.5), (disk, 0.2), (commit, 0.1)] {
                    if r.chance(p) {
                        on.push(k);
                    }
                }
                tags |= tag(r, 7, 0.3) | tag(r, 5, 0.1) | tag(r, 13, 0.05);
                let state = pick(r, 0.9, 2, 3);
                let dominant = (state == 2).then(|| if r.chance(0.85) { cpu_all } else { mem });
                (state, Some(3), dominant)
            }
            Activity::Game => {
                for (k, p) in [(cpu_1t, 0.6), (vram, 0.4), (gpu, 0.3)] {
                    if r.chance(p) {
                        on.push(k);
                    }
                }
                tags |= tag(r, 21, 0.2) | tag(r, 18, 0.05) | tag(r, 38, 0.1) | tag(r, 16, 0.05);
                let state = if r.chance(0.7) {
                    2
                } else {
                    pick(r, 0.67, 4, 3)
                };
                let dominant = (state == 2).then(|| if r.chance(0.7) { gpu } else { cpu_1t });
                (state, Some(2), dominant)
            }
            Activity::Media => {
                for (k, p) in [(gpu, 0.5), (net, 0.6)] {
                    if r.chance(p) {
                        on.push(k);
                    }
                }
                tags |= tag(r, 19, 0.1);
                (pick(r, 0.7, 3, 4), Some(6), None)
            }
            Activity::Ai => {
                for (k, p) in [(vram, 0.8), (mem_bw, 0.3)] {
                    if r.chance(p) {
                        on.push(k);
                    }
                }
                tags |= 1
                    << if (self.run / 30).is_multiple_of(2) {
                        32
                    } else {
                        33
                    };
                tags |= tag(r, 35, 0.1) | tag(r, 31, 0.05);
                (2, Some(4), Some(if r.chance(0.6) { gpu } else { vram }))
            }
            Activity::Vr => {
                for (k, p) in [(net, 0.7), (cpu_1t, 0.4)] {
                    if r.chance(p) {
                        on.push(k);
                    }
                }
                tags |= tag(r, 30, 0.5) | tag(r, 18, 0.05);
                let state = pick(r, 0.8, 2, 3);
                let dominant = (state == 2).then(|| if r.chance(0.6) { gpu } else { net });
                (state, Some(1), dominant)
            }
        };
        let reason = match state {
            2 => Some(if r.chance(0.8) { 1.0 } else { 2.0 }),
            4 => Some(5.0),
            _ => r.chance(0.02).then_some(8.0),
        };
        let confidence = if state == 1 {
            0.9 + 0.1 * r.unit_f64()
        } else {
            0.5 + 0.5 * r.unit_f64()
        };
        let headroom = matches!(
            self.activity,
            Activity::Game | Activity::Media | Activity::Vr
        )
        .then(|| 0.6 * r.unit_f64());
        let mut out = vec![
            Some(f64::from(state)),
            workload.map(f64::from),
            reason,
            Some(confidence),
            headroom,
            Some(tags as f64),
            Some(20.0),
        ];
        for (k, score) in self.scores.iter_mut().enumerate() {
            let role = if dominant == Some(k) {
                3
            } else if on.contains(&k) {
                pick(r, 0.9, 1, 2)
            } else {
                0
            };
            let target = [0.1, 0.7, 0.7, 0.95][usize::from(role)];
            *score =
                (*score + (target - *score) * 0.1 + 0.02 * (r.unit_f64() - 0.5)).clamp(0.0, 1.5);
            out.push(Some(*score));
            out.push(Some(f64::from(role)));
        }
        out.push(
            (self.activity == Activity::Build && self.run > 10)
                .then(|| 4.8e9 + 1e6 * r.range_i64(0, 3) as f64),
        );
        out
    }
}

/// Writes the labels of the seconds of `[from, to)` that `keep` keeps as sealed blocks of `group`, written directly
/// (4 h blocks, `from` and `to` on the 4 h grid, a block without a second left out), with the group's
/// sealed-until mark at `to`. `ids` and `defs` are [`register_labels`]'s.
pub fn seal_labels(
    conn: &Connection,
    group: GroupId,
    (ids, defs): (&[SeriesId], &[LabelDef]),
    labels: &mut LabelGen,
    (from, to): (i64, i64),
    keep: impl Fn(i64) -> bool,
) {
    let mut block = from;
    while block < to {
        let ticks: Vec<i64> = (block..block + crate::seal::BLOCK_4H_US)
            .step_by(1_000_000)
            .filter(|t| keep(*t))
            .collect();
        insert_label_block(conn, group, (ids, defs), labels, block, &ticks);
        block += crate::seal::BLOCK_4H_US;
    }
    crate::seal::set_sealed_until(conn, group, ts(to)).expect("mark");
}

/// Writes one sealed block of `group` that starts at `start` and holds `ticks` (increasing), with the next seconds of
/// `labels`, directly and without moving the group's sealed-until mark; nothing without a tick.
pub fn insert_label_block(
    conn: &Connection,
    group: GroupId,
    (ids, defs): (&[SeriesId], &[LabelDef]),
    labels: &mut LabelGen,
    start: i64,
    ticks: &[i64],
) {
    if ticks.is_empty() {
        return;
    }
    let resolutions: Vec<Resolution> = defs
        .iter()
        .map(|d| Resolution::new(d.lsb).expect("lsb"))
        .collect();
    let mut columns: Vec<Vec<ChunkSample>> = vec![Vec::new(); ids.len()];
    for _ in ticks {
        for ((column, value), resolution) in columns
            .iter_mut()
            .zip(labels.next_second())
            .zip(&resolutions)
        {
            column.push(crate::open_block::quantize_sample(
                *resolution,
                value,
                SampleFlags::NONE,
            ));
        }
    }
    let ticks: Vec<Timestamp> = ticks.iter().map(|t| ts(*t)).collect();
    let sealed =
        crate::seal::encode_block_from(group, ts(start), &ticks, ids.iter().copied().zip(columns))
            .expect("block");
    crate::seal::insert_block(conn, &sealed).expect("insert");
}

/// The frame of `group` at `tick` with the next second of `labels` for `ids` (SI values, as the classifier sends
/// them).
pub fn label_gen_frame(
    group: GroupId,
    tick: i64,
    ids: &[SeriesId],
    labels: &mut LabelGen,
) -> GroupFrame {
    let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = ids
        .iter()
        .zip(labels.next_second())
        .map(|(id, v)| (*id, v, SampleFlags::NONE))
        .collect();
    frame(group, tick, &samples)
}

/// Item 518 (BC-3327): sets one row's blob to `bytes` zero bytes with `update`, an UPDATE that changes one row and
/// takes the size as `?1`. On a connection of its own, without a journal, so that the blob is written to the file
/// once (these blobs are megabytes long); the store's other connections must be closed, and the store is in WAL
/// mode again afterwards.
pub fn oversize(path: &Path, update: &str, bytes: usize) {
    let conn = Connection::open(path).expect("open");
    let mode = |m: &str| -> String {
        conn.query_row(&format!("PRAGMA journal_mode = {m}"), [], |r| r.get(0))
            .expect("journal mode")
    };
    assert_eq!(mode("OFF"), "off", "no other connection");
    conn.pragma_update(None, "synchronous", "OFF")
        .expect("synchronous");
    let changed = conn
        .execute(update, [i64::try_from(bytes).expect("size")])
        .expect("oversize");
    assert_eq!(changed, 1, "{update}");
    assert_eq!(mode("WAL"), "wal");
}

/// Item 518 (BC-3426): runs `update` on the store at `path` while the definition of `table` has `strict` replaced by
/// `loose` and is not STRICT, so that the update can store what only a damaged file holds (a value of another type,
/// NULL in a NOT NULL column: one flipped bit of a value's serial type); the definition is restored afterwards, so
/// that `db::open` accepts the file again. The store's other connections must be closed. Returns the rows changed.
pub fn loosened(path: &Path, table: &str, (strict, loose): (&str, &str), update: &str) -> usize {
    let definition = |sql: &str| {
        let conn = Connection::open(path).expect("open");
        conn.execute_batch("PRAGMA writable_schema = ON")
            .expect("writable schema");
        let changed = conn
            .execute(
                "UPDATE sqlite_schema SET sql = ?1 WHERE type = 'table' AND name = ?2",
                (sql, table),
            )
            .expect("definition");
        assert_eq!(changed, 1, "{table}");
    };
    let original: String = Connection::open(path)
        .expect("open")
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1",
            [table],
            |r| r.get(0),
        )
        .expect("definition");
    let lax = original.replace(strict, loose).replace(") STRICT", ")");
    assert!(lax != original && !lax.contains("STRICT"), "{original}");
    definition(&lax);
    let changed = Connection::open(path)
        .expect("open")
        .execute(update, [])
        .expect("update");
    definition(&original);
    changed
}

/// Item 518: sets SQLite's heap limit to `bytes` (`PRAGMA hard_heap_limit`) and returns the limit it reads back. The
/// limit is the whole process's: only a test that runs alone in a process of its own sets it
/// (`inventory::tests::fresh`).
pub fn heap_limit(conn: &Connection, bytes: i64) -> i64 {
    conn.query_row(&format!("PRAGMA hard_heap_limit = {bytes}"), [], |r| {
        r.get(0)
    })
    .expect("heap limit")
}

/// The `detail` lines of `EXPLAIN QUERY PLAN sql` (parameters unbound, so NULL).
pub fn query_plan(conn: &Connection, sql: &str) -> Vec<String> {
    let mut st = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("explain");
    let mut rows = st.raw_query();
    let mut out = Vec::new();
    while let Some(r) = rows.next().expect("plan row") {
        out.push(r.get::<_, String>(3).expect("detail"));
    }
    out
}

/// BC-3334 (item 560): every store writer of perfy-store's tests commits without a flush (`no_flush` after it) or
/// says why it keeps `FULL`; a new test writer that forgets it fails here, not only slowly. `bench_tests.rs` and
/// `recovery_tests.rs` keep `FULL` for all their writers (benchmarks of the production commit, the kill harness).
#[test]
fn every_test_writer_commits_without_a_flush_or_says_why_not() {
    use perfy_testkit::sources::{flushing_store_writers, rust_files};
    let sources = rust_files(Path::new(env!("CARGO_MANIFEST_DIR")), &["src", "tests"]);
    assert!(
        sources.iter().any(|s| s.path == "src/testutil.rs"),
        "the scan reads the crate's sources"
    );
    let found = flushing_store_writers(
        &sources,
        &["fixture", "Writer::new", "Writer::resume"],
        &["src/bench_tests.rs", "src/recovery_tests.rs"],
    );
    assert_eq!(
        found,
        Vec::<String>::new(),
        "call no_flush after each writer below, or mark it `// keeps FULL: <reason>` on its line or the 3 lines above (docs/dev/testing.md section 4)"
    );
}

/// Item 635 (reviews stray-1 and delete-1, BC-3931): flips the low bit of the serial type of column `column` in the
/// record of row `rowid` of the b-tree `btree` (a table, or an index, whose records end with the rowid) in the closed
/// store at `path`: 6 (an 8-byte integer) becomes 7 (a real of about 8.8e-309), 9 (the integer 1) becomes 8 (the
/// integer 0). Only that copy of the key changes, as one flipped bit on disk does: SQLite keeps a key in the table's
/// record and in each index entry, and an SQL update (`loosened`) rewrites both. The store's other connections must be
/// closed; its log is checkpointed first. Returns the old serial type.
pub fn flip_serial_type(path: &Path, btree: &str, rowid: i64, column: usize) -> u64 {
    let (mut file, page_size, root) = file_and_root(path, btree);
    let record = find_record(&file, page_size, root, Of::Row(rowid)).expect("row found");
    let (header, n) = varint(&file, record);
    let mut at = record + n;
    let mut col = 0;
    while at < record + header as usize {
        let (serial, n) = varint(&file, at);
        if col == column {
            assert!(
                n == 1 && matches!(serial, 6..=9),
                "serial type {serial} of column {column} in {btree}"
            );
            file[at] ^= 1;
            std::fs::write(path, &file).expect("write");
            return serial;
        }
        at += n;
        col += 1;
    }
    panic!("no column {column} in the record of row {rowid} of {btree}");
}

/// Item 635 (reviews rebuild-1 and rebuild-4, BC-3931): flips bit `bit` (0 the lowest) of the stored integer of column
/// `column` in the record of row `rowid` of the b-tree `btree` (as [`flip_serial_type`]) in the closed store at `path`:
/// the value becomes another integer, as one flipped bit on disk leaves it, in that copy of the key only. The column
/// must hold an integer of 1 to 8 bytes (serial types 1 to 6; 0 and 1 have no bytes). The store's other connections must
/// be closed; its log is checkpointed first. Returns the new value.
pub fn flip_integer_bit(path: &Path, btree: &str, rowid: i64, column: usize, bit: u32) -> i64 {
    let (mut file, page_size, root) = file_and_root(path, btree);
    let record = find_record(&file, page_size, root, Of::Row(rowid)).expect("row found");
    let (header, n) = varint(&file, record);
    let mut at = record + n;
    let mut body = record + header as usize;
    let mut col = 0;
    while at < record + header as usize {
        let (serial, n) = varint(&file, at);
        if col == column {
            assert!(
                matches!(serial, 1..=6),
                "serial type {serial} of column {column} in {btree}"
            );
            let bytes = &mut file[body..body + serial_size(serial)];
            let at = bytes.len() - 1 - bit as usize / 8;
            bytes[at] ^= 1 << (bit % 8);
            let sign = if bytes[0] & 0x80 != 0 { -1 } else { 0 };
            let flipped = bytes.iter().fold(sign, |v, b| (v << 8) | i64::from(*b));
            std::fs::write(path, &file).expect("write");
            return flipped;
        }
        body += serial_size(serial);
        at += n;
        col += 1;
    }
    panic!("no column {column} in the record of row {rowid} of {btree}");
}

/// Item 635: makes the record of row `rowid` of `table` in the closed store at `path` unreadable: its header length
/// becomes 16256 bytes, longer than the record, so that every read of a column of the row fails with SQLITE_CORRUPT
/// (and no other row changes). The record must be shorter than 16256 bytes.
pub fn break_record_header(path: &Path, table: &str, rowid: i64) {
    let (mut file, page_size, root) = file_and_root(path, table);
    let record = find_record(&file, page_size, root, Of::Row(rowid)).expect("row found");
    assert!(file[record] < 0x80, "a one-byte header length");
    // A first serial type below 0x80 follows: the varint 0xFF, x reads (0x7F << 7) | x, at least 16256.
    file[record] = 0xFF;
    std::fs::write(path, &file).expect("write");
}

/// Item 635: makes the last leaf page of the b-tree `btree` of the closed store at `path` one that does not read (a page
/// type SQLite does not know).
pub fn break_last_leaf(path: &Path, btree: &str) {
    let (mut file, page_size, mut page) = file_and_root(path, btree);
    loop {
        let base = (page as usize - 1) * page_size;
        if !matches!(file[base], 0x02 | 0x05) {
            file[base] = 0xFF;
            std::fs::write(path, &file).expect("write");
            return;
        }
        page = u32::from_be_bytes([
            file[base + 8],
            file[base + 9],
            file[base + 10],
            file[base + 11],
        ]);
    }
}

/// A record of a b-tree: a row's, by its id, or a mark's of `job_state`, whose b-tree is keyed by the name.
#[derive(Debug, Clone, Copy)]
enum Of<'a> {
    Row(i64),
    Mark(&'a str),
}

/// The file offset of the record `of` in the b-tree whose root is `page` (SQLite file format, section "B-tree Pages"): a
/// table leaf cell's key, or the last column (a mark: the first one) of an index record.
fn find_record(file: &[u8], page_size: usize, page: u32, of: Of<'_>) -> Option<usize> {
    let base = (page as usize - 1) * page_size;
    let header = if page == 1 { base + 100 } else { base };
    let kind = file[header];
    let interior = matches!(kind, 0x02 | 0x05);
    let cells = usize::from(u16::from_be_bytes([file[header + 3], file[header + 4]]));
    let pointers = header + if interior { 12 } else { 8 };
    let child =
        |at: usize| u32::from_be_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]]);
    for c in 0..cells {
        let cell = base
            + usize::from(u16::from_be_bytes([
                file[pointers + 2 * c],
                file[pointers + 2 * c + 1],
            ]));
        match kind {
            0x05 => {
                if let Some(found) = find_record(file, page_size, child(cell), of) {
                    return Some(found);
                }
            }
            0x0D => {
                let (_, n) = varint(file, cell);
                let (key, m) = varint(file, cell + n);
                if matches!(of, Of::Row(rowid) if key as i64 == rowid) {
                    return Some(cell + n + m);
                }
            }
            0x02 | 0x0A => {
                let mut at = cell;
                if kind == 0x02 {
                    if let Some(found) = find_record(file, page_size, child(cell), of) {
                        return Some(found);
                    }
                    at += 4;
                }
                let (_, n) = varint(file, at);
                let found = match of {
                    Of::Row(rowid) => record_rowid(file, at + n) == Some(rowid),
                    Of::Mark(name) => {
                        let (header, m) = varint(file, at + n);
                        let (serial, _) = varint(file, at + n + m);
                        let from = at + n + header as usize;
                        serial == 13 + 2 * name.len() as u64
                            && file[from..from + name.len()] == *name.as_bytes()
                    }
                };
                if found {
                    return Some(at + n);
                }
            }
            _ => panic!("b-tree page type {kind}"),
        }
    }
    if interior {
        return find_record(file, page_size, child(header + 8), of);
    }
    None
}

/// The last column of the record at `record`, when it is an integer (an index record's rowid).
fn record_rowid(file: &[u8], record: usize) -> Option<i64> {
    let (header, n) = varint(file, record);
    let mut at = record + n;
    let mut body = record + header as usize;
    let mut last = None;
    while at < record + header as usize {
        let (serial, n) = varint(file, at);
        last = Some((serial, body));
        body += serial_size(serial);
        at += n;
    }
    let (serial, at) = last?;
    match serial {
        8 => Some(0),
        9 => Some(1),
        1..=6 => {
            let mut v: i64 = if file[at] & 0x80 != 0 { -1 } else { 0 };
            for b in &file[at..at + serial_size(serial)] {
                v = (v << 8) | i64::from(*b);
            }
            Some(v)
        }
        _ => None,
    }
}

/// The size of a value of SQLite serial type `serial`.
fn serial_size(serial: u64) -> usize {
    match serial {
        0 | 8..=11 => 0,
        1..=4 => serial as usize,
        5 => 6,
        6 | 7 => 8,
        n => ((n - 12) / 2) as usize,
    }
}

/// SQLite's varint at `at`: its value and its length.
fn varint(file: &[u8], at: usize) -> (u64, usize) {
    let mut v = 0u64;
    for k in 0..8 {
        let c = file[at + k];
        v = (v << 7) | u64::from(c & 0x7F);
        if c & 0x80 == 0 {
            return (v, k + 1);
        }
    }
    ((v << 8) | u64::from(file[at + 8]), 9)
}

/// Which bytes of a column [`flip_key_bit`] changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyPart {
    /// Its serial type in the record header.
    Type,
    /// Its value.
    Value,
}

/// Item 635 (BC-3931): flips bit `bit` (0 the lowest) of the serial type or of the value of column `column` in the
/// record of row `rowid` of the b-tree `btree` (a table, or an index, whose records end with the rowid) in the closed
/// store at `path`, as one flipped bit on disk does: only that copy of the key changes. False, and nothing changed, for a
/// bit past the end of the value (0 and 1 have no bytes). The store's other connections must be closed; its log is
/// checkpointed first.
pub fn flip_key_bit(
    path: &Path,
    btree: &str,
    rowid: i64,
    column: usize,
    part: KeyPart,
    bit: u32,
) -> bool {
    flip_key_bits(path, btree, &[rowid], column, part, bit)
}

/// [`flip_key_bit`] in the records of several rows.
pub fn flip_key_bits(
    path: &Path,
    btree: &str,
    rowids: &[i64],
    column: usize,
    part: KeyPart,
    bit: u32,
) -> bool {
    let rows: Vec<Of<'_>> = rowids.iter().map(|id| Of::Row(*id)).collect();
    flip_bits(path, btree, &rows, column, part, bit)
}

/// [`flip_key_bit`] in the time of the `job_state` mark `name`.
pub fn flip_mark_bit(path: &Path, name: &str, part: KeyPart, bit: u32) -> bool {
    flip_bits(path, "job_state", &[Of::Mark(name)], 1, part, bit)
}

fn flip_bits(
    path: &Path,
    btree: &str,
    records: &[Of<'_>],
    column: usize,
    part: KeyPart,
    bit: u32,
) -> bool {
    let (mut file, page_size, root) = file_and_root(path, btree);
    for of in records {
        let record = find_record(&file, page_size, root, *of).expect("record found");
        let (header, n) = varint(&file, record);
        let mut at = record + n;
        let mut body = record + header as usize;
        for _ in 0..column {
            let (serial, n) = varint(&file, at);
            body += serial_size(serial);
            at += n;
        }
        assert!(at < record + header as usize, "column {column} of {btree}");
        let (serial, n) = varint(&file, at);
        match part {
            KeyPart::Type => file[at + n - 1] ^= 1 << bit,
            KeyPart::Value if (bit as usize) < 8 * serial_size(serial) => {
                file[body + serial_size(serial) - 1 - bit as usize / 8] ^= 1 << (bit % 8);
            }
            KeyPart::Value => return false,
        }
    }
    std::fs::write(path, &file).expect("write");
    true
}

/// A stored row number of a table: a row's own, or a key of a page above the leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowNumber {
    /// Its place in the file and its length (a varint).
    pub at: usize,
    pub len: usize,
    pub number: i64,
    /// The leaf page it lies on, counted from the first (a key above the leaves: the page it leads to).
    pub leaf: usize,
    pub interior: bool,
}

/// Security review stage-1 (BC-3746): every row number of the table `table` in the closed store at `path`, in stored
/// order; its log is checkpointed first.
pub fn row_numbers(path: &Path, table: &str) -> Vec<RowNumber> {
    fn walk(file: &[u8], size: usize, page: u32, leaf: &mut usize, out: &mut Vec<RowNumber>) {
        let base = (page as usize - 1) * size;
        let interior = match file[base] {
            0x05 => true,
            0x0D => false,
            kind => panic!("b-tree page type {kind}"),
        };
        let u32_at =
            |at: usize| u32::from_be_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]]);
        let cells = usize::from(u16::from_be_bytes([file[base + 3], file[base + 4]]));
        let pointers = base + if interior { 12 } else { 8 };
        for c in 0..cells {
            let at = pointers + 2 * c;
            let cell = base + usize::from(u16::from_be_bytes([file[at], file[at + 1]]));
            let key = if interior {
                walk(file, size, u32_at(cell), leaf, out);
                cell + 4
            } else {
                cell + varint(file, cell).1
            };
            let (number, len) = varint(file, key);
            out.push(RowNumber {
                at: key,
                len,
                number: number as i64,
                leaf: if interior { *leaf - 1 } else { *leaf },
                interior,
            });
        }
        if interior {
            walk(file, size, u32_at(base + 8), leaf, out);
        } else {
            *leaf += 1;
        }
    }
    let (file, size, root) = file_and_root(path, table);
    let mut out = Vec::new();
    walk(&file, size, root, &mut 0, &mut out);
    out
}

/// Replaces the row number `n` ([`row_numbers`]) by `number`, which must have as many bytes.
pub fn set_row_number(path: &Path, n: &RowNumber, number: i64) {
    let mut file = std::fs::read(path).expect("read");
    for k in 0..n.len {
        let more = if k + 1 < n.len { 0x80 } else { 0 };
        file[n.at + k] = more | (number >> (7 * (n.len - 1 - k)) & 0x7F) as u8;
    }
    assert_eq!(
        varint(&file, n.at),
        (number as u64, n.len),
        "the same length"
    );
    std::fs::write(path, &file).expect("write");
}

/// The bytes of the closed store at `path` after a checkpoint of its log, its page size and the root page of `btree`.
fn file_and_root(path: &Path, btree: &str) -> (Vec<u8>, usize, u32) {
    let root: u32 = if btree == "sqlite_schema" {
        // The schema's own table, which has no row for itself; no connection, which would read a schema that an earlier
        // damage may have broken.
        1
    } else {
        let conn = Connection::open(path).expect("open");
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .expect("checkpoint");
        conn.query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name = ?1",
            [btree],
            |r| r.get(0),
        )
        .expect("root page")
    };
    let file = std::fs::read(path).expect("read");
    let page_size = match u16::from_be_bytes([file[16], file[17]]) {
        1 => 65_536,
        n => usize::from(n),
    };
    (file, page_size, root)
}
