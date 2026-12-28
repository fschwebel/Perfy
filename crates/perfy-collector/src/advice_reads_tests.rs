//! Item 504: the Advice readers that keep decoded blocks between their reads ([`crate::advice_reads`]), read only
//! the label series they use (the cross scan) and read the headroom and the GAME seconds in one pass give what the
//! readers gave before (plain reads of every series, two passes), on seeded stores that hold compacted days, sealed
//! 4 h blocks, the open block, GAME sessions across a UTC midnight and chunks that do not decode.
//!
//! The store: from 2026-10-03 00:00 UTC to the third day's 14:30, ticks each second (a seeded 1 % missing) in the
//! windows the readers read: an AI session 13:00-15:00 (`ollama.exe` holding GPU memory) and a GAME session from
//! 19:00 to 02:00 the next day (`game.exe` in the foreground, a browser holding GPU memory, `prime95.exe` some
//! minutes), with seeded labels (state, workload, tags, headroom, the roles and scores of memory, commit, all-core
//! CPU, GPU and memory bandwidth, and the reference clock from the second day on, so that the cross scan rebuilds it
//! from the all-core score before; `offload` in the second half of each AI hour), clocks, temperatures and their
//! limit, the GPU memory holders (the second day holding their peaks, and those of the VRAM), the parked flags of two
//! logical processors of CCD1, the game list flag, the display and the power source, with an `x3d_misplaced`
//! episode over each GAME session and an inventory with a V-Cache CCD. The daily job runs at
//! the third day's 12:00 (the first two days compacted), and the third day's 12:00-14:30 stays in the open block,
//! with an AI session. The third day has no headroom, so the GAME seconds read its state and workload labels
//! themselves. Two chunks of the second (compacted) day are spoiled: the tags' and a GPU holder's; plain and kept
//! reads give their seconds as unknown alike.
//!
//! Item 514 (LABEL-UNDECODABLE, BC-977): each reader with the second day's chunk of each series it reads spoiled, one
//! at a time, against the same store intact. A block that does not decode is unknown: the cross scan counts its hours
//! as unreadable (a clock, temperature or limit block leaves its blocks without clocks or limits), the GAME seconds
//! leave its day out (a read error of the whole window until item 529) while the headroom leaves its seconds out, the
//! slice readers and the VRAM history leave its
//! seconds out and count them (a `label.tags` block only the AI placement's offload medians), the cool-start clock
//! leaves out the runs it holds, and the timeline, the pipe's `Timeline` and Explain's stored record leave out the
//! labels of a block of a series they show, with a note. Before, its seconds read as seconds without the series: a day
//! with its `label.tags` chunk spoiled read 0 thermal-limit seconds of GAME with no hour unreadable.
//!
//! Item 529 (QUARANTINE-CHUNKS, BC-977): each reader reads a chunk moved to quarantine as one that does not decode in
//! place (the tests at the end), and so does the cross scan after a real daily job moved it, whose label rollups leave
//! the block's seconds out.

use crate::advice_cmd::StressHours;
use crate::advice_reads::SeriesReads;
use perfy_analyze::advice::workload_rules::{EpisodeSummary, ResourceRef, SessionSummary};
use perfy_analyze::label::{State, Tag, Tags};
use perfy_analyze::score::ResourceKind;
use perfy_analyze::workload::Workload;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::inventory::{Item, Snapshot};
use perfy_model::metrics;
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::db::{Access, open};
use perfy_store::jobs::JobPolicy;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::labels::{EpisodeRow, SessionRow};
use perfy_store::rollup::Level;
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::{Rng, TestDir, check};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

const DAY: i64 = 86_400;
const H: i64 = 3_600;
const GIB: f64 = (1u64 << 30) as f64;
/// 2026-10-03 00:00 UTC.
const T0: i64 = 1_790_985_600;
/// The end of the data: the third day's 14:30.
const END: i64 = T0 + 2 * DAY + 14 * H + 1800;
/// The daily job's time: the third day's 12:00.
const DAILY: i64 = T0 + 2 * DAY + 12 * H;
/// The second day's start: its blocks are compacted into one, whose chunks the tests spoil.
const DAY2: i64 = T0 + DAY;
/// The series whose chunk of the second (compacted) day is spoiled in the stores of the item 504 tests.
const SPOILED: [&str; 2] = ["label.tags", "gpu.proc.first.local"];

fn ts(s: i64) -> Timestamp {
    Timestamp::from_secs(s)
}

fn sample(v: f64) -> Sample {
    Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    }
}

fn row(pid: u64, image: &str, private: u64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: pid as i64,
        parent_pid: 4,
        image: Arc::from(image),
        cpu_time: Some(156_250),
        working_set: private,
        private_bytes: private,
        io_read_bytes: Some(0),
        io_write_bytes: None,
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

/// The tags of the `x3d_misplaced` episodes over the GAME sessions.
fn x3d_misplaced() -> Tags {
    let mut t = Tags::EMPTY;
    t.insert(Tag::X3dMisplaced);
    t
}

/// What runs in the second `t`: `Some(Workload::Ai)` 13:00-15:00, `Some(Workload::Game)` 19:00-02:00, else nothing
/// (no tick is written).
fn window(t: i64) -> Option<Workload> {
    match t.rem_euclid(DAY) / H {
        13 | 14 => Some(Workload::Ai),
        19..=23 | 0 | 1 => Some(Workload::Game),
        _ => None,
    }
}

/// A seeded store (see the module documentation) and what the readers take besides it.
struct Seeded {
    db: PathBuf,
    /// The GAME and AI sessions of the store, as the telemetry summary reads them.
    sessions: Vec<SessionSummary>,
    /// An `x3d_misplaced` episode over each GAME session.
    episodes: Vec<EpisodeSummary>,
    /// An inventory with a V-Cache CCD (CCD0) for the X3D placement.
    inventory: Snapshot,
    _dir: TestDir,
}

impl Seeded {
    /// A seeded store with the chunks of [`SPOILED`] spoiled.
    fn build(name: &str, rng: &mut Rng) -> Seeded {
        Seeded::build_with(name, rng, &SPOILED)
    }

    /// A seeded store with the second day's chunk of each series of `spoiled` spoiled ([`Seeded::spoil`]).
    fn build_with(name: &str, rng: &mut Rng, spoiled: &[&str]) -> Seeded {
        Seeded::build_full(name, rng, spoiled, None)
    }

    /// [`Seeded::build_with`], with the chunk of `before_daily` in the second day's 00:00 block spoiled before the daily
    /// job runs (item 529): its steps report the block, the job moves it to quarantine, and the second day's label
    /// group stays in 4 h blocks (a group-day holding a row that does not decode is not compacted).
    fn build_full(
        name: &str,
        rng: &mut Rng,
        spoiled: &[&str],
        before_daily: Option<&str>,
    ) -> Seeded {
        let dir = TestDir::new(name);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).expect("data directory");
        let db = data.join(crate::datadir::DB_FILE);
        let conn = open(&db, Access::ReadWrite).expect("open");
        let policy = StagePolicy {
            interval_us: 600_000_000,
            max_pending_samples: 1 << 18,
            ..StagePolicy::default()
        };
        let mut w = Writer::new(conn, policy);
        crate::analytics::tests::no_flush(&w);
        let g = crate::analytics::ANALYSED_GROUP;
        w.register_group(g, "fast", 1_000_000).expect("group");
        let gl = LABEL_GROUP.id;
        w.register_group(gl, LABEL_GROUP.name, LABEL_GROUP.period_us)
            .expect("label group");
        let since = ts(T0);
        let mut reg = |metric: &str, entity: EntityKey, source: &str, group: GroupId| -> SeriesId {
            let d = metrics::desc(metric, entity, source).expect("series");
            w.register_series(&d, group, since).expect("register")
        };
        let sys = EntityKey::system;
        let pkg = || EntityKey::cpu_package(0);
        let mem = EntityKey::memory;
        let gpu = || EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_1&REV_C0\4&1&0&0").expect("gpu");
        // Labels: what the cross scan, the headroom and the GAME seconds read, and series they do not use.
        let labels: Vec<(SeriesId, &str)> = vec![
            (reg("label.state", sys(), "analytics", gl), "state"),
            (reg("label.workload", sys(), "analytics", gl), "workload"),
            (reg("label.tags", sys(), "analytics", gl), "tags"),
            (reg("label.version", sys(), "analytics", gl), "version"),
            (reg("label.confidence", sys(), "analytics", gl), "unit"),
            (reg("label.headroom", sys(), "analytics", gl), "headroom"),
            (
                reg("label.clock.reference", pkg(), "analytics", gl),
                "reference",
            ),
            (reg("label.role.mem", mem(), "analytics", gl), "role"),
            (reg("label.score.mem", mem(), "analytics", gl), "unit"),
            (reg("label.role.commit", mem(), "analytics", gl), "role"),
            (reg("label.score.commit", mem(), "analytics", gl), "unit"),
            (reg("label.role.cpu_all", pkg(), "analytics", gl), "role"),
            (
                reg("label.score.cpu_all", pkg(), "analytics", gl),
                "cpu_all",
            ),
            (reg("label.role.gpu", gpu(), "analytics", gl), "role"),
            (reg("label.score.gpu", gpu(), "analytics", gl), "unit"),
            (reg("label.role.mem_bw", mem(), "analytics", gl), "role"),
        ];
        // The analysed group: clocks and temperatures, the GPU memory holders, the VRAM, the parked flags, the game
        // list flag, the display and the power source.
        let fast: Vec<(SeriesId, &str)> = vec![
            (reg("cpu.freq.actual", pkg(), "pdh-cpu", g), "hz"),
            (reg("cpu.tctl", pkg(), "rmsdk", g), "temp"),
            (reg("cpu.htc.limit", pkg(), "rmsdk", g), "limit"),
            (reg("gpu.proc.first.pid", gpu(), "pdh", g), "pid1"),
            (reg("gpu.proc.first.local", gpu(), "pdh", g), "bytes1"),
            (reg("gpu.proc.first.non_local", gpu(), "pdh", g), "small"),
            (reg("gpu.proc.second.pid", gpu(), "pdh", g), "pid2"),
            (reg("gpu.proc.second.local", gpu(), "pdh", g), "bytes2"),
            (reg("gpu.proc.second.non_local", gpu(), "pdh", g), "small"),
            (reg("gpu.vram.dedicated", gpu(), "pdh", g), "vram"),
            (
                reg(
                    "cpu.parked",
                    EntityKey::cpu_logical(0, 1, 8, 16),
                    "pdh-cpu",
                    g,
                ),
                "flag",
            ),
            (
                reg(
                    "cpu.parked",
                    EntityKey::cpu_logical(0, 1, 8, 17),
                    "pdh-cpu",
                    g,
                ),
                "flag",
            ),
            (reg("session.game_listed", sys(), "agent", g), "flag"),
            (
                reg("session.display.refresh", sys(), "agent", g),
                "hz_display",
            ),
            (reg("session.display.index", sys(), "agent", g), "zero"),
            (reg("power.ac", sys(), "battery", g), "flag"),
        ];
        let mut stress_from = T0 + 20 * H + rng.range_i64(0, 3) * H;
        let mut t = T0;
        let mut write = |w: &mut Writer, rng: &mut Rng, until: i64, t: &mut i64| {
            while *t < until {
                let now = *t;
                *t += 1;
                let Some(workload) = window(now) else {
                    continue;
                };
                // A seeded gap now and then.
                if rng.chance(0.01) {
                    continue;
                }
                let game = workload == Workload::Game;
                let state = if game && rng.chance(0.4) {
                    State::Capped
                } else {
                    State::Limited
                };
                let mut tags = Tags::EMPTY;
                for tag in [
                    Tag::ThermalLimit,
                    Tag::ClockDeficit,
                    Tag::EcoreMisplaced,
                    Tag::Power,
                ] {
                    if rng.chance(0.2) {
                        tags.insert(tag);
                    }
                }
                // Item 514: the AI model offloaded in the second half of each AI hour (no draw: the seeded values are
                // those of the stores before), for the AI placement's offload medians.
                if !game && now.rem_euclid(H) >= H / 2 {
                    tags.insert(Tag::Offload);
                }
                let second_day = if (DAY2..DAY2 + DAY).contains(&now) {
                    2.0
                } else {
                    0.0
                };
                let value = |rng: &mut Rng, kind: &str| -> f64 {
                    match kind {
                        "state" => f64::from(state.code()),
                        "workload" => f64::from(workload.code()),
                        "tags" => tags.bits() as f64,
                        "version" => 1.0,
                        "unit" | "headroom" => rng.range_i64(0, 100) as f64 / 100.0,
                        // CPU_ALL runs (S̃ ≥ .6) in the first 20 minutes of each hour.
                        "cpu_all" => {
                            if now.rem_euclid(H) < 1200 {
                                0.8
                            } else {
                                rng.range_i64(0, 50) as f64 / 100.0
                            }
                        }
                        "reference" => 4.0e9 + rng.range_i64(0, 1000) as f64 * 1e6,
                        "role" => rng.range_i64(0, 3) as f64,
                        "hz" => 3.0e9 + rng.range_i64(0, 2000) as f64 * 1e6,
                        "temp" => 40.0 + rng.range_i64(0, 55) as f64,
                        "limit" => 95.0,
                        "pid1" => {
                            if game {
                                2000.0
                            } else {
                                4000.0
                            }
                        }
                        // Item 514: the second day holds the peaks of the GPU memory, so that leaving its seconds
                        // out shows in the peaks.
                        "bytes1" => {
                            6.0 * GIB
                                + rng.range_i64(0, 2048) as f64 * (1u64 << 20) as f64
                                + second_day * GIB
                        }
                        "small" => rng.range_i64(0, 64) as f64 * (1u64 << 20) as f64,
                        "pid2" => 3000.0,
                        "bytes2" => rng.range_i64(1, 3) as f64 * GIB,
                        "vram" => {
                            8.0 * GIB
                                + rng.range_i64(0, 1024) as f64 * (1u64 << 20) as f64
                                + second_day * GIB
                        }
                        "flag" => rng.range_i64(0, 1) as f64,
                        "hz_display" => [60.0, 144.0][rng.below(2) as usize],
                        _ => 0.0,
                    }
                };
                let mut fast_samples: Vec<(SeriesId, Sample)> = fast
                    .iter()
                    .map(|(id, kind)| (*id, sample(value(rng, kind))))
                    .collect();
                fast_samples.sort_by_key(|(id, _)| *id);
                let stressed = game && (stress_from..stress_from + 600).contains(&now);
                if now >= stress_from + 600 {
                    stress_from += DAY;
                }
                let mut rows = vec![row(100, "svc.exe", 64 << 20)];
                rows.push(if game {
                    row(2000, "game.exe", 6 << 30)
                } else {
                    row(4000, "ollama.exe", 4 << 30)
                });
                rows.push(row(3000, "browser.exe", 2 << 30));
                if stressed {
                    rows.push(row(5000, "prime95.exe", 8 << 30));
                }
                let fg = if game { 2000 } else { 4000 };
                let section = ProcessSection {
                    group: g,
                    tick: ts(now),
                    activity: Activity::Unknown,
                    data: ProcessTick {
                        rows,
                        other: OtherBucket::default(),
                        foreground: Some((fg, fg as i64)),
                    },
                };
                w.accept_with_processes(
                    &GroupFrame {
                        group: g,
                        tick: ts(now),
                        samples: fast_samples,
                    },
                    Some(&section),
                )
                .expect("accept");
                // The stored reference clock from the second day on: the scan rebuilds it from the CPU_ALL score for
                // the first day's labels, as for labels of older builds. No headroom on the third day: the GAME
                // seconds read its state and workload labels themselves.
                let mut label_samples: Vec<(SeriesId, Sample)> = labels
                    .iter()
                    .filter(|(_, kind)| match *kind {
                        "reference" => now >= T0 + DAY,
                        "headroom" => now < T0 + 2 * DAY,
                        _ => true,
                    })
                    .map(|(id, kind)| (*id, sample(value(rng, kind))))
                    .collect();
                label_samples.sort_by_key(|(id, _)| *id);
                w.accept(&GroupFrame {
                    group: gl,
                    tick: ts(now),
                    samples: label_samples,
                })
                .expect("accept");
            }
        };
        write(&mut w, rng, DAILY, &mut t);
        w.stage().expect("stage");
        let mut sessions = Vec::new();
        // The AI and GAME sessions of the first two days, and the AI session of the third day in the open block.
        let runs = (0..2)
            .flat_map(|d| {
                let day = T0 + d * DAY;
                [
                    (Workload::Ai, day + 13 * H, day + 15 * H, "ollama.exe"),
                    (Workload::Game, day + 19 * H, day + DAY + 2 * H, "game.exe"),
                ]
            })
            .chain([(Workload::Ai, T0 + 2 * DAY + 13 * H, END, "ollama.exe")]);
        for (workload, from, to, top) in runs {
            let seconds = u32::try_from(to - from).unwrap_or(u32::MAX);
            assert!(
                w.record_session(SessionRow {
                    workload: workload.code(),
                    start: ts(from),
                    end: ts(to),
                    seconds,
                    version: 1,
                    states: vec![(State::Limited.code(), seconds)],
                    limiters: Vec::new(),
                    peaks: Vec::new(),
                    means: Vec::new(),
                    top: vec![(top.to_owned(), 0.8), ("browser.exe".to_owned(), 0.1)],
                    fps_p50: None,
                    fps_p1: None,
                    game: None,
                    fps_capped: None,
                }),
                "session"
            );
            // An `x3d_misplaced` episode over each GAME session, stored for the evaluation's game list.
            if workload == Workload::Game {
                assert!(
                    w.record_episode(EpisodeRow {
                        resource: ResourceKind::Cpu1T as u8,
                        entity: "cpu/pkg0".to_owned(),
                        start: ts(from),
                        end: ts(to),
                        sustained: true,
                        tags: x3d_misplaced().bits(),
                        confidence: 0.9,
                        workload: Some(workload.code()),
                        version: 1,
                        top: Vec::new(),
                    }),
                    "episode"
                );
            }
            sessions.push(SessionSummary {
                workload,
                start: ts(from),
                end: ts(to),
                seconds,
                limiters: Vec::new(),
                peaks: Vec::new(),
                means: Vec::new(),
                top: vec![(top.to_owned(), 0.8), ("browser.exe".to_owned(), 0.1)],
                fps_p50: None,
                fps_p1: None,
                game: None,
                fps_capped: None,
            });
        }
        w.stage().expect("stage");
        if let Some(metric) = before_daily {
            spoil_chunk(&db, metric, DAY2);
        }
        // The daily job: rollups, the first two days compacted, the third day's blocks before 12:00 sealed.
        w.run_daily(ts(DAILY), &JobPolicy::default())
            .expect("daily job");
        // The third day's 12:00-14:30 stays in the open block.
        write(&mut w, rng, END, &mut t);
        w.stage().expect("stage");
        let conn = w.connection();
        let count = |sql: &str, from: i64, to: i64| -> i64 {
            conn.query_row(sql, (from * 1_000_000, to * 1_000_000), |r| r.get(0))
                .expect("count")
        };
        // Each group's first two days are one compacted block each (but the label group's second day with a chunk
        // spoiled before the job: its four 4 h blocks), and the third day's 12:00 block is open.
        let compacted = if before_daily.is_some() { 7 } else { 4 };
        assert_eq!(
            (
                count(
                    "SELECT count(*) FROM raw_ticks WHERE block_start >= ?1 AND block_start < ?2",
                    T0,
                    T0 + 2 * DAY
                ),
                count(
                    "SELECT count(*) FROM raw_ticks WHERE block_start >= ?1 AND block_start < ?2",
                    DAILY,
                    END
                )
            ),
            (compacted, 0),
            "compacted days and open block"
        );
        let inventory = Snapshot::new(
            ts(T0),
            [
                ("cpu.pkg0.ccd0.l3_bytes", 96u64 << 20),
                ("cpu.pkg0.ccd1.l3_bytes", 32 << 20),
            ]
            .iter()
            .map(|(k, v)| Item::new(k, &v.to_string()).expect("item"))
            .collect(),
        )
        .expect("snapshot");
        // Stored as well, for the evaluation's inputs of a PC with a V-Cache CCD.
        w.record_inventory(&inventory).expect("inventory");
        drop(w);
        let episodes = sessions
            .iter()
            .filter(|s| s.workload == Workload::Game)
            .map(|s| EpisodeSummary {
                resource: ResourceRef::new(ResourceKind::Cpu1T, "CPU"),
                start: s.start,
                end: s.end,
                sustained: true,
                tags: x3d_misplaced(),
                workload: Some(Workload::Game),
                top: Vec::new(),
            })
            .collect();
        let store = Seeded {
            db,
            sessions,
            episodes,
            inventory,
            _dir: dir,
        };
        for metric in spoiled {
            store.spoil(metric);
        }
        store
    }

    fn view(&self) -> StoreView {
        StoreView::open(&self.db).expect("view")
    }

    /// Spoils the chunk of `metric` in the second day's compacted block ([`Seeded::spoil_at`]). Returns the bytes it
    /// held, for [`Seeded::restore`].
    fn spoil(&self, metric: &str) -> Vec<u8> {
        self.spoil_at(metric, DAY2)
    }

    /// Spoils the chunk of `metric` in the compacted block of the day that starts at `day` (s): its last byte (in its
    /// checksum) flipped, so that the chunk always changes (BC-3303), and checked to read as a block that does not
    /// decode. Returns the bytes it held, for [`Seeded::restore_at`].
    fn spoil_at(&self, metric: &str, day: i64) -> Vec<u8> {
        let data = spoil_chunk(&self.db, metric, day);
        let view = self.view();
        let e = view
            .series()
            .expect("catalogue")
            .into_iter()
            .find(|e| e.metric == metric)
            .expect("spoiled series");
        let read = view
            .read_series(e.id, ts(day), ts(day + DAY))
            .expect("read");
        assert_eq!(read.corrupt.len(), 1, "{metric} does not decode");
        data
    }

    /// Puts back the bytes [`Seeded::spoil`] returned for `metric`.
    fn restore(&self, metric: &str, data: Vec<u8>) {
        self.restore_at(metric, DAY2, data);
    }

    /// Puts back the bytes [`Seeded::spoil_at`] returned for `metric` and `day`.
    fn restore_at(&self, metric: &str, day: i64, data: Vec<u8>) {
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let changed = conn
            .execute(
                "UPDATE raw_chunk SET data = ?1 WHERE block_start = ?2 AND series IN (SELECT s.id FROM series s \
                 JOIN metric m ON m.id = s.metric WHERE m.name = ?3)",
                (data, day * 1_000_000, metric),
            )
            .expect("restore");
        assert_eq!(changed, 1, "{metric} restored");
    }

    /// Item 529: moves the second day's chunk of `metric`, spoiled by [`Seeded::spoil`], to quarantine with
    /// `quarantine::move_row`, as the daily job moves the rows its steps report. Returns what [`Seeded::unquarantine`]
    /// puts back.
    fn quarantine(&self, metric: &str) -> Moved {
        let view = self.view();
        let e = view
            .series()
            .expect("catalogue")
            .into_iter()
            .find(|e| e.metric == metric)
            .expect("series");
        let row = view
            .read_series(e.id, ts(DAY2), ts(DAY2 + DAY))
            .expect("read")
            .corrupt
            .into_iter()
            .next()
            .expect("the spoiled chunk");
        drop(view);
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let columns = conn
            .query_row(
                "SELECT id, series, block_start, valid_count, min_value, max_value FROM raw_chunk WHERE id = ?1",
                [row.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .expect("chunk row");
        let quarantine_id = perfy_store::quarantine::move_row(&conn, &row)
            .expect("move")
            .expect("moved");
        Moved {
            columns,
            quarantine_id,
        }
    }

    /// Puts back the chunk row [`Seeded::quarantine`] moved, with `data` as its blob, and removes its quarantine row
    /// and event.
    fn unquarantine(&self, moved: Moved, data: Vec<u8>) {
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let (id, series, start, valid, min, max) = moved.columns;
        conn.execute(
            "DELETE FROM quarantine WHERE id = ?1",
            [moved.quarantine_id],
        )
        .expect("quarantine row");
        conn.execute(
            "DELETE FROM event WHERE id = (SELECT max(id) FROM event WHERE kind = 3)",
            [],
        )
        .expect("quarantine event");
        conn.execute(
            "INSERT INTO raw_chunk (id, series, block_start, valid_count, min_value, max_value, data) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (id, series, start, valid, min, max, data),
        )
        .expect("chunk row back");
    }
}

/// A chunk row moved by [`Seeded::quarantine`]: its columns but the blob (id, series, block start, valid count, min,
/// max) and its quarantine row.
struct Moved {
    columns: (i64, i64, i64, i64, Option<i64>, Option<i64>),
    quarantine_id: i64,
}

/// Spoils the chunk of `metric` in the block that starts at `block` (s): its last byte (in its checksum) flipped, so that
/// the chunk always changes (BC-3303). Returns the bytes it held.
fn spoil_chunk(db: &std::path::Path, metric: &str, block: i64) -> Vec<u8> {
    let conn = open(db, Access::ReadWrite).expect("open");
    let (id, data): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT c.id, c.data FROM raw_chunk c JOIN series s ON s.id = c.series \
             JOIN metric m ON m.id = s.metric WHERE c.block_start = ?1 AND m.name = ?2",
            (block * 1_000_000, metric),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("chunk");
    let mut spoiled = data.clone();
    if let Some(last) = spoiled.last_mut() {
        *last ^= 0xFF;
    }
    conn.execute(
        "UPDATE raw_chunk SET data = ?1 WHERE id = ?2",
        (spoiled, id),
    )
    .expect("spoil");
    data
}

/// The cross scan of a seeded store's telemetry window with `reads`: its days, tools, read notes and cooling clocks.
fn cross_scan(store: &Seeded, reads: &mut SeriesReads) -> Result<String, String> {
    let view = store.view();
    let entries = view.series().map_err(|e| e.to_string())?;
    let from = ts(END - 30 * DAY);
    let rollups = view
        .label_rollups(Level::L1, from, ts(END + 1))
        .map_err(|e| e.to_string())?;
    let scan = crate::workload_cmd::cross_scan_with(
        &view,
        &entries,
        &rollups.days,
        &StressHours::default(),
        (None, false),
        reads,
    )?;
    Ok(format!("{scan:?}"))
}

/// Item 504: the cross scan reading only the label series it uses, each keeping the blocks of its last read, gives
/// what it gave reading every label series plainly. The one difference, which these stores do not hold, is a read
/// error of a label series the scan does not use: it no longer leaves the block's hours unread.
#[test]
fn the_cross_scan_of_the_used_label_series_equals_the_plain_reads_of_every_series() {
    check("advice-reads-cross-scan", 2, |rng, case| {
        let store = Seeded::build(&format!("advice-reads-scan-{case}"), rng);
        let reference = cross_scan(&store, &mut SeriesReads::reference())?;
        let kept = cross_scan(&store, &mut SeriesReads::last_read())?;
        if reference.contains("CrossDay") && kept == reference {
            Ok(())
        } else {
            Err(format!("{kept}\nagainst\n{reference}"))
        }
    });
}

/// The slice readers' results over a seeded store, each reader reading through its own value of `make`, as in an
/// evaluation (the game VRAM, the AI placement, the X3D placement, the game list and the VRAM history), with those
/// values.
fn slice_readers(
    store: &Seeded,
    make: impl Fn() -> SeriesReads,
) -> Result<(String, Vec<SeriesReads>), String> {
    let view = store.view();
    let entries = view.series().map_err(|e| e.to_string())?;
    let sessions = &store.sessions;
    let mut reads: Vec<SeriesReads> = (0..5).map(|_| make()).collect();
    let [a, b, c, d, e] = reads.as_mut_slice() else {
        return Err("five readers".to_owned());
    };
    let game_vram = crate::workload_cmd::game_vram_with(&view, &entries, sessions, a)?;
    let placement = crate::workload_cmd::ai_placement_read_with(&view, &entries, sessions, b)?;
    let x3d = crate::advice_cmd::x3d_placement_with(
        &view,
        &entries,
        (Some(&store.inventory), sessions),
        c,
    )?;
    let listed =
        crate::advice_cmd::game_listed_with(&view, &entries, (sessions, &store.episodes), d)?;
    let vram = crate::advice_cmd::vram_peaks_with(
        &view,
        &entries,
        (Some(&store.inventory), sessions, &placement.processes),
        e,
    )?;
    Ok((
        format!("{game_vram:?}\n{placement:?}\n{x3d:?}\n{listed:?}\n{vram:?}"),
        reads,
    ))
}

/// Item 504: the slice readers keeping each series' last decoded blocks give what they gave reading plainly.
#[test]
fn the_slice_readers_with_kept_blocks_equal_the_plain_reads() {
    check("advice-reads-slices", 2, |rng, case| {
        let store = Seeded::build(&format!("advice-reads-slices-{case}"), rng);
        let (reference, _) = slice_readers(&store, SeriesReads::reference)?;
        let (kept, _) = slice_readers(&store, SeriesReads::last_read)?;
        let read = [
            "GameVram {",
            "AiPlacement {",
            "X3dPlacement {",
            "GameListedSeconds {",
            "VramPeak {",
        ]
        .iter()
        .all(|found| reference.contains(found));
        if read && kept == reference {
            Ok(())
        } else {
            Err(format!("{kept}\nagainst\n{reference}"))
        }
    });
}

/// The telemetry window of the seeded stores.
const WINDOW: (i64, i64) = (END - 30 * DAY, END + 1);

/// The UTC days of the seeded stores' data, all of which hold GAME seconds.
fn game_days() -> BTreeSet<perfy_analyze::advice::date::Date> {
    (0..3)
        .map(|d| perfy_analyze::advice::date::Date::of(ts(T0 + d * DAY)))
        .collect()
}

/// The one pass over the window with `entries` as the catalogue.
fn one_pass(
    store: &Seeded,
    view: &StoreView,
    entries: &[SeriesEntry],
) -> Result<crate::workload_cmd::HeadroomAndGame, String> {
    one_pass_on(store, view, entries, &game_days())
}

/// [`one_pass`] counting the GAME seconds of `days` only.
fn one_pass_on(
    store: &Seeded,
    view: &StoreView,
    entries: &[SeriesEntry],
    days: &BTreeSet<perfy_analyze::advice::date::Date>,
) -> Result<crate::workload_cmd::HeadroomAndGame, String> {
    crate::workload_cmd::headroom_and_game_seconds(
        view,
        entries,
        (&store.sessions, days),
        ts(WINDOW.0),
        ts(WINDOW.1),
    )
}

/// The GAME seconds read alone over the window with `entries` as the catalogue.
fn game_seconds_alone(
    store: &Seeded,
    view: &StoreView,
    entries: &[SeriesEntry],
) -> Result<
    (
        perfy_analyze::advice::workload_rules::GameSeconds,
        crate::workload_cmd::DisplaysRead,
    ),
    String,
> {
    crate::workload_cmd::game_seconds_alone(
        view,
        entries,
        &store.sessions,
        &game_days(),
        ts(WINDOW.0),
        ts(WINDOW.1),
    )
}

/// The headroom read alone over the window with `entries` as the catalogue.
fn headroom_alone(
    view: &StoreView,
    entries: &[SeriesEntry],
) -> Result<crate::workload_cmd::Headroom, String> {
    crate::workload_cmd::headroom_alone(view, entries, ts(WINDOW.0), ts(WINDOW.1))
}

/// Item 504: the headroom and the GAME seconds read in one pass give what the two reads gave. Item 514 (review
/// 514-correctness-4, BC-3405): the stores hold no spoiled label chunk (a `label.tags` chunk was a read error of the
/// GAME seconds from item 514 to item 529, and leaves its day out since, so that both sides gave the same result and
/// their GAME values went uncompared), only the GPU holder's, and the GAME seconds must read.
#[test]
fn the_one_pass_of_headroom_and_game_seconds_equals_the_two_reads() {
    check("advice-reads-one-pass", 2, |rng, case| {
        let store = Seeded::build_with(
            &format!("advice-reads-one-pass-{case}"),
            rng,
            &["gpu.proc.first.local"],
        );
        let view = store.view();
        let entries = view.series().map_err(|e| e.to_string())?;
        let one = one_pass(&store, &view, &entries)?;
        let two = (
            headroom_alone(&view, &entries)?,
            game_seconds_alone(&store, &view, &entries),
        );
        if !one.0.1.is_empty() && one.1.is_ok() && format!("{one:?}") == format!("{two:?}") {
            Ok(())
        } else {
            Err(format!("{one:?}\nagainst\n{two:?}"))
        }
    });
}

/// `entries` with the series of `metric` given an id the store does not hold, so that its reads fail (unknown series)
/// and every other series reads as before: one series' read error. A bad stored scale cannot stand for it, as the
/// view builds its open block from every series' scale and all its reads then fail.
fn unreadable(entries: &[SeriesEntry], metric: &str) -> Vec<SeriesEntry> {
    let absent = entries
        .iter()
        .map(|e| e.id.0)
        .max()
        .unwrap_or(0)
        .saturating_add(1000);
    entries
        .iter()
        .cloned()
        .map(|mut e| {
            if e.metric == metric {
                e.id = SeriesId(absent);
            }
            e
        })
        .collect()
}

/// Item 504 (review 504-correctness-2): a read error of a series that only the GAME seconds read
/// (`session.display.refresh`) leaves the GAME seconds out with that error, which the telemetry names in the Inputs
/// paragraph (`ReadNotes::game_seconds_error`), and the one pass goes on: its headroom is the headroom read alone.
#[test]
fn a_read_error_of_the_game_seconds_leaves_the_headroom() {
    let store = Seeded::build("advice-reads-game-error", &mut Rng::new(5041));
    let view = store.view();
    let entries = unreadable(
        &view.series().expect("catalogue"),
        "session.display.refresh",
    );
    let error =
        game_seconds_alone(&store, &view, &entries).expect_err("the GAME seconds alone fail");
    let headroom = headroom_alone(&view, &entries).expect("the headroom alone reads");
    let one = one_pass(&store, &view, &entries).map(|(h, g)| (format!("{h:?}"), g.map(|_| ())));
    assert_eq!(one, Ok((format!("{headroom:?}"), Err(error))));
}

/// Item 504 (review 504-correctness-2): a read error of the headroom ends the one pass, as it ended the evaluation
/// when the headroom was read alone.
#[test]
fn a_read_error_of_the_headroom_ends_the_one_pass() {
    let store = Seeded::build("advice-reads-headroom-error", &mut Rng::new(5042));
    let view = store.view();
    let entries = unreadable(&view.series().expect("catalogue"), "label.headroom");
    let error = headroom_alone(&view, &entries).expect_err("the headroom alone fails");
    assert_eq!(one_pass(&store, &view, &entries).map(|_| ()), Err(error));
}

/// Item 504 (review 504-correctness-2): an interrupted read of the GAME seconds ends the one pass (BC-975), not only
/// the GAME seconds: with a catalogue without the headroom and the display index, the GAME seconds' labels are the
/// pass's first reads.
#[test]
fn an_interrupted_read_of_the_game_seconds_ends_the_one_pass() {
    let store = Seeded::build("advice-reads-interrupted", &mut Rng::new(5043));
    let view = store.view();
    let entries: Vec<SeriesEntry> = view
        .series()
        .expect("catalogue")
        .into_iter()
        .filter(|e| e.metric != "label.headroom" && e.metric != "session.display.index")
        .collect();
    let interrupt = perfy_store::interrupt::Interrupt::new();
    interrupt.interrupt();
    let one =
        perfy_store::interrupt::scope(&interrupt, || one_pass(&store, &view, &entries).map(|_| ()));
    assert!(
        one.as_ref().is_err_and(|e| e.contains("interrupted")),
        "{one:?}"
    );
}

/// Item 504: each reader keeps at most the bytes of decoded blocks its reads are given
/// ([`crate::advice_reads::KEPT_BYTES`] in an evaluation): with 256 KiB, less than one read's blocks of the seeded
/// store take, the cross scan and each slice reader keep at most 256 KiB, decode again the blocks they could not
/// keep, and give the result of plain reads.
#[test]
fn each_reader_keeps_at_most_its_bound_of_decoded_blocks() {
    const BUDGET: usize = 256 << 10;
    let store = Seeded::build("advice-reads-bound", &mut Rng::new(504));
    let mut tight = SeriesReads::keeping(DecodedBlocks::new(BUDGET));
    let scanned = cross_scan(&store, &mut tight).expect("scan");
    let mut roomy = SeriesReads::last_read();
    cross_scan(&store, &mut roomy).expect("scan");
    let (sliced, readers) =
        slice_readers(&store, || SeriesReads::keeping(DecodedBlocks::new(BUDGET))).expect("slices");
    let peaks: Vec<usize> = std::iter::once(&tight)
        .chain(&readers)
        .map(SeriesReads::peak_bytes)
        .collect();
    let reference_scan = cross_scan(&store, &mut SeriesReads::reference()).expect("scan");
    let (reference_slices, _) = slice_readers(&store, SeriesReads::reference).expect("slices");
    assert_eq!(
        (
            peaks.iter().all(|p| *p <= BUDGET),
            tight.decodes() > roomy.decodes(),
            scanned == reference_scan,
            sliced == reference_slices
        ),
        (true, true, true, true),
        "{peaks:?} {} {}",
        tight.decodes(),
        roomy.decodes()
    );
}

// Item 514 (LABEL-UNDECODABLE, BC-977): a block that does not decode is unknown, never seconds without the series.

/// The start of the cause each reader names for the second day's spoiled block of `metric`.
fn names_block(cause: &str, metric: &str) -> bool {
    cause.starts_with(&format!(
        "{metric}: the block of 2026-10-04T00:00:00Z does not decode ("
    ))
}

/// The label series the cross scan reads (`workload_cmd::scan_metric`): the state, the workload, the tags, the stored
/// reference clock, the roles of memory and commit, and the all-core CPU role and score.
const SCAN_LABELS: [&str; 8] = [
    "label.state",
    "label.workload",
    "label.tags",
    "label.clock.reference",
    "label.role.mem",
    "label.role.commit",
    "label.role.cpu_all",
    "label.score.cpu_all",
];

/// The series of the GPU memory holders.
const HOLDERS: [&str; 6] = [
    "gpu.proc.first.pid",
    "gpu.proc.first.local",
    "gpu.proc.first.non_local",
    "gpu.proc.second.pid",
    "gpu.proc.second.local",
    "gpu.proc.second.non_local",
];

/// The hours of the second day that hold data, all of which the cross scan reads: 00 and 01 of the first GAME
/// session, 13 and 14 of an AI session, 19 to 23 of the second GAME session.
fn day2_hours() -> usize {
    (0..24).filter(|h| window(DAY2 + h * H).is_some()).count()
}

/// The cross scan of the seeded store's telemetry window with the stress-tool hours of `hours`: its rows and what it
/// read.
fn scan_parts(
    store: &Seeded,
    hours: &StressHours,
) -> (
    Vec<perfy_analyze::advice::workload_rules::CrossDay>,
    crate::workload_cmd::ScanRead,
) {
    let view = store.view();
    let entries = view.series().expect("catalogue");
    let rollups = view
        .label_rollups(Level::L1, ts(WINDOW.0), ts(WINDOW.1))
        .expect("label rollups");
    let (days, _, read, _) = crate::workload_cmd::cross_scan_with(
        &view,
        &entries,
        &rollups.days,
        hours,
        (None, false),
        &mut SeriesReads::last_read(),
    )
    .expect("scan");
    (days, read)
}

/// The rows of `days` of every UTC day but the second.
fn other_days(
    days: &[perfy_analyze::advice::workload_rules::CrossDay],
) -> Vec<perfy_analyze::advice::workload_rules::CrossDay> {
    let second = perfy_analyze::advice::date::Date::of(ts(DAY2));
    days.iter().filter(|d| d.day != second).copied().collect()
}

/// The rows of `days` of the second UTC day.
fn second_day(
    days: &[perfy_analyze::advice::workload_rules::CrossDay],
) -> Vec<perfy_analyze::advice::workload_rules::CrossDay> {
    let second = perfy_analyze::advice::date::Date::of(ts(DAY2));
    days.iter().filter(|d| d.day == second).copied().collect()
}

/// Item 514: with the second day's chunk of each label series the cross scan reads spoiled, one at a time, the scan
/// counts that day's hours as unreadable, names the block, and reads the other days as with the store intact; the
/// unreadable hours' seconds come from the rollups, not checked for a stress tool (`unread_buckets`): that day's rows
/// are those of the store intact when no hour is checked (a bound of 0 block reads, the other path to
/// `unread_buckets`). Before, those hours read as hours without the series: with `label.tags`, a day of GAME without
/// a thermal-limit second, and no hour unreadable.
#[test]
fn the_cross_scan_counts_the_hours_of_a_label_block_that_does_not_decode_as_unreadable() {
    let store = Seeded::build_with("advice-reads-514-scan", &mut Rng::new(5141), &[]);
    let (intact_days, intact) = scan_parts(&store, &StressHours::default());
    let unchecked = second_day(&scan_parts(&store, &StressHours::with_budget(0)).0);
    let mut got = Vec::new();
    for metric in SCAN_LABELS {
        let bytes = store.spoil(metric);
        let (days, read) = scan_parts(&store, &StressHours::default());
        store.restore(metric, bytes);
        got.push((
            metric,
            read.unreadable,
            read.error.is_some_and(|e| {
                e.strip_prefix("labels: ")
                    .is_some_and(|e| names_block(e, metric))
            }),
            other_days(&days) == other_days(&intact_days),
            second_day(&days) == unchecked,
        ));
    }
    let expected: Vec<(&str, usize, bool, bool, bool)> = SCAN_LABELS
        .iter()
        .map(|m| (*m, day2_hours(), true, true, true))
        .collect();
    assert_eq!(
        (
            intact.unreadable,
            second_day(&intact_days) != unchecked && !unchecked.is_empty(),
            got,
            scan_parts(&store, &StressHours::default()).0 == intact_days
        ),
        (0, true, expected, true)
    );
}

/// Item 514: with the second day's chunk of a clock, temperature or temperature-limit series spoiled, one at a time,
/// the cross scan names the block as the clocks' read error, which leaves that day's 4 scanned 4 h blocks without
/// clocks (their stored tags count) or without limits, reads every hour, and reads the other days as with the store
/// intact. Before, those seconds read as seconds without a clock, a temperature or a stored limit, and nothing was
/// named.
#[test]
fn the_cross_scan_names_a_clock_block_that_does_not_decode_as_a_read_error() {
    let store = Seeded::build_with("advice-reads-514-clocks", &mut Rng::new(5142), &[]);
    let (intact_days, intact) = scan_parts(&store, &StressHours::default());
    let series = ["cpu.freq.actual", "cpu.tctl", "cpu.htc.limit"];
    let mut got = Vec::new();
    for metric in series {
        let bytes = store.spoil(metric);
        let (days, read) = scan_parts(&store, &StressHours::default());
        store.restore(metric, bytes);
        got.push((
            metric,
            (read.read, read.unreadable),
            (read.clocks_left, read.limits_left),
            read.clock_error.is_some_and(|e| {
                ["clocks: ", "temperature limits: "]
                    .iter()
                    .any(|what| e.strip_prefix(what).is_some_and(|e| names_block(e, metric)))
            }),
            other_days(&days) == other_days(&intact_days),
        ));
    }
    // Per series: the hours read and unreadable, the blocks left without clocks and without limits, whether the error
    // names the block, and whether the other days read as intact.
    type Got<'a> = (&'a str, (usize, usize), (usize, usize), bool, bool);
    let expected: Vec<Got> = series
        .iter()
        .map(|m| {
            let left = if *m == "cpu.htc.limit" {
                (0, 4)
            } else {
                (4, 0)
            };
            (*m, (intact.read, 0), left, true, true)
        })
        .collect();
    assert_eq!(
        (
            intact.clock_error,
            intact.clocks_left,
            intact.limits_left,
            got
        ),
        (None, 0, 0, expected)
    );
}

/// The series the headroom reads: their spoiled block leaves its seconds out of the headroom.
const HEADROOM_SERIES: [&str; 3] = ["label.headroom", "label.state", "label.workload"];

/// Item 514, item 529 (review 529-robustness-1): with the second day's chunk of each series the headroom and the GAME
/// seconds read spoiled, one at a time, the GAME seconds leave that day out, name the block, and count the other days as
/// a read of the store intact without the second day does; the headroom is no error: a block of its own series leaves
/// that day's CAPPED seconds out (the day has no headroom row; the other days' rows are those of the store intact), one
/// of a series only the GAME seconds read leaves it as intact. Before item 514, the GAME seconds read those seconds as
/// seconds without the series (no tag, not GAME or CAPPED, no refresh rate, display or power reading); until item 529,
/// such a block was a read error that left the GAME seconds of every day out.
#[test]
fn a_block_that_does_not_decode_leaves_its_day_out_of_the_game_seconds_and_its_seconds_out_of_the_headroom()
 {
    let store = Seeded::build_with("advice-reads-514-one-pass", &mut Rng::new(5143), &[]);
    let entries = store.view().series().expect("catalogue");
    let (intact, intact_game) = one_pass(&store, &store.view(), &entries).expect("one pass");
    let second = perfy_analyze::advice::date::Date::of(ts(DAY2));
    let without_day2: Vec<_> = intact
        .1
        .iter()
        .filter(|d| d.day != second)
        .copied()
        .collect();
    // The GAME seconds of the days but those of `left_out` (s) on the store intact.
    let without = |left_out: &[i64]| {
        let mut days = game_days();
        for d in left_out {
            days.remove(&perfy_analyze::advice::date::Date::of(ts(*d)));
        }
        one_pass_on(&store, &store.view(), &entries, &days)
            .expect("one pass")
            .1
            .expect("the GAME seconds of the other days")
            .0
    };
    let other_game = without(&[DAY2]);
    let series = [
        "label.headroom",
        "label.state",
        "label.workload",
        "label.tags",
        "session.display.refresh",
        "session.display.index",
        "power.ac",
    ];
    let mut got = Vec::new();
    for metric in series {
        let bytes = store.spoil(metric);
        let one = one_pass(&store, &store.view(), &entries);
        store.restore(metric, bytes);
        let Ok((headroom, game)) = one else {
            got.push((metric, false, false));
            continue;
        };
        let expected_rows = if HEADROOM_SERIES.contains(&metric) {
            headroom.1 == without_day2
        } else {
            headroom == intact
        };
        got.push((
            metric,
            expected_rows,
            // The power sample of the third day's first GAME seconds is the second day's last one (within its hold):
            // the block leaves both days out.
            game.is_ok_and(|(g, d)| {
                let left_out: &[i64] = if metric == "power.ac" {
                    &[DAY2, DAY2 + DAY]
                } else {
                    &[DAY2]
                };
                g == without(left_out)
                    && d.days_left_out == left_out.len()
                    && d.left_out_cause.is_some_and(|e| names_block(&e, metric))
            }),
        ));
    }
    let expected: Vec<(&str, bool, bool)> = series.iter().map(|m| (*m, true, true)).collect();
    assert_eq!(
        (
            intact_game.is_ok_and(|(g, d)| g != other_game && d.days_left_out == 0),
            intact.1.len() > without_day2.len(),
            got
        ),
        (true, true, expected)
    );
}

/// Item 514 (review 514-tests-6), item 529: the GAME seconds of a day read the power source from 10 s before its
/// midnight (the hold of a power sample), so that a `power.ac` block of the day before that does not decode leaves out
/// the GAME seconds of a day read alone when its first GAME second lies within the hold after that block's end: the
/// third day's, whose GAME session goes on from the second day. The same read of the store intact counts them.
#[test]
fn a_power_block_that_does_not_decode_within_the_hold_before_a_game_second_leaves_the_day_out() {
    let store = Seeded::build_with("advice-reads-514-power-hold", &mut Rng::new(5151), &[]);
    let third = T0 + 2 * DAY;
    let game_seconds = |store: &Seeded| {
        let view = store.view();
        let entries = view.series().expect("catalogue");
        let days: BTreeSet<perfy_analyze::advice::date::Date> =
            [perfy_analyze::advice::date::Date::of(ts(third))].into();
        crate::workload_cmd::headroom_and_game_seconds(
            &view,
            &entries,
            (&store.sessions, &days),
            ts(third),
            ts(WINDOW.1),
        )
        .expect("one pass")
        .1
        .map(|(g, d)| {
            (
                g == perfy_analyze::advice::workload_rules::GameSeconds::default(),
                d.days_left_out,
                d.left_out_cause
                    .is_some_and(|e| names_block(&e, "power.ac")),
            )
        })
    };
    let intact = game_seconds(&store);
    let spoiled = with_spoiled(&store, &["power.ac"], game_seconds);
    assert_eq!(
        (intact, spoiled),
        (Ok((false, 0, false)), Ok((true, 1, true)))
    );
}

/// The game VRAM of the seeded store's GAME sessions: its games and background holders, and the sessions, unreadable
/// seconds and seconds not read of what it read (the cause, which names the series spoiled, is left out).
fn game_vram(store: &Seeded) -> (String, (u64, u64, u64)) {
    let view = store.view();
    let entries = view.series().expect("catalogue");
    let (games, holders, read) = crate::workload_cmd::game_vram_with(
        &view,
        &entries,
        &store.sessions,
        &mut SeriesReads::last_read(),
    )
    .expect("game VRAM");
    (
        format!("{games:?} {holders:?}"),
        (read.sessions, read.unreadable, read.not_read.seconds),
    )
}

/// The cause the game VRAM names for the seconds it left out.
fn game_vram_cause(store: &Seeded) -> Option<String> {
    let view = store.view();
    let entries = view.series().expect("catalogue");
    crate::workload_cmd::game_vram_with(
        &view,
        &entries,
        &store.sessions,
        &mut SeriesReads::last_read(),
    )
    .expect("game VRAM")
    .2
    .not_read
    .cause
}

/// Spoils the second day's chunk of each series of `metrics`, reads with `read`, and puts the chunks back.
fn with_spoiled<T>(store: &Seeded, metrics: &[&str], read: impl Fn(&Seeded) -> T) -> T {
    let saved: Vec<(&str, Vec<u8>)> = metrics.iter().map(|m| (*m, store.spoil(m))).collect();
    let out = read(store);
    for (metric, bytes) in saved {
        store.restore(metric, bytes);
    }
    out
}

/// Item 514: with the second day's chunk of each holder series spoiled, one at a time, the game VRAM leaves the
/// second day's seconds of its sessions out for every holder and counts them (00:00-02:00 of the first session,
/// 19:00-24:00 of the second), naming the block: it reads as with every holder series of that day spoiled, whose
/// seconds hold the game's peaks. Before, only the spoiled series read as no value there (a non-local series as 0
/// bytes), so that the other rank's holder, the game itself with a series of the second rank spoiled, still counted
/// in those seconds, and nothing named them.
#[test]
fn the_game_vram_leaves_out_the_seconds_of_a_holder_block_that_does_not_decode() {
    let store = Seeded::build_with("advice-reads-514-game-vram", &mut Rng::new(5144), &[]);
    let intact = game_vram(&store);
    let every = with_spoiled(&store, &HOLDERS, game_vram);
    let got: Vec<(&str, bool, bool)> = HOLDERS
        .iter()
        .map(|m| {
            with_spoiled(&store, &[m], |s| {
                (
                    *m,
                    game_vram(s) == every,
                    game_vram_cause(s).is_some_and(|c| names_block(&c, m)),
                )
            })
        })
        .collect();
    let expected: Vec<(&str, bool, bool)> = HOLDERS.iter().map(|m| (*m, true, true)).collect();
    assert_eq!(
        (intact.0 != every.0, intact.1, every.1, got),
        (true, (2, 0, 0), (2, 0, 7 * 3600), expected),
        "{intact:?}\n{every:?}"
    );
}

/// The AI placement of the seeded store's AI sessions.
fn ai_placement(store: &Seeded) -> crate::workload_cmd::AiPlacementRead {
    let view = store.view();
    let entries = view.series().expect("catalogue");
    crate::workload_cmd::ai_placement_read_with(
        &view,
        &entries,
        &store.sessions,
        &mut SeriesReads::last_read(),
    )
    .expect("AI placement")
}

/// Item 514: with the second day's chunk of each holder series spoiled, one at a time, the AI placement leaves the
/// second day's AI seconds (13:00-15:00) out whole and counts them, naming the block: it reads as with every holder
/// series spoiled, the second day's AI process and peak gone. Before, a holder series read as no value there, so that a
/// second could count another AI holder's memory.
#[test]
fn the_ai_placement_leaves_out_the_seconds_of_a_holder_block_that_does_not_decode() {
    let store = Seeded::build_with("advice-reads-514-ai", &mut Rng::new(5145), &[]);
    let intact = ai_placement(&store);
    let every = with_spoiled(&store, &HOLDERS, ai_placement);
    let got: Vec<(&str, bool, bool)> = HOLDERS
        .iter()
        .map(|m| {
            with_spoiled(&store, &[m], |s| {
                let read = ai_placement(s);
                // The causes name the series spoiled.
                let counted = |r: &crate::workload_cmd::AiPlacementRead| {
                    (
                        r.placement,
                        r.processes.clone(),
                        r.not_read.seconds,
                        r.offload_not_read.seconds,
                    )
                };
                (
                    *m,
                    counted(&read) == counted(&every),
                    read.not_read.cause.is_some_and(|c| names_block(&c, m)),
                )
            })
        })
        .collect();
    let expected: Vec<(&str, bool, bool)> = HOLDERS.iter().map(|m| (*m, true, true)).collect();
    let peak =
        |r: &crate::workload_cmd::AiPlacementRead| r.placement.as_ref().map(|p| p.peak_bytes);
    assert_eq!(
        (
            (intact.not_read.seconds, intact.offload_not_read.seconds),
            (every.not_read.seconds, every.offload_not_read.seconds),
            intact.processes.len() > every.processes.len(),
            peak(&intact) > peak(&every),
            got
        ),
        ((0, 0), (2 * 3600, 0), true, true, expected),
        "{intact:?}\n{every:?}"
    );
}

/// Item 514 (review 514-robustness-5, BC-3404): with the second day's chunk of `label.tags` spoiled, the AI placement
/// keeps the second day's AI seconds for the peaks and the AI process, whose holder series decode, and leaves them out
/// of the offload medians only (a second of unknown offload), counting them and naming the block: its peaks and
/// processes are those of the store intact, its offload medians those of every series spoiled. With the tags in the
/// same slots as the holders, the whole seconds were left out, the second day's peak and AI process with them.
#[test]
fn the_ai_placement_leaves_a_tags_block_that_does_not_decode_out_of_the_offload_only() {
    let store = Seeded::build_with("advice-reads-514-ai-tags", &mut Rng::new(5152), &[]);
    let intact = ai_placement(&store);
    let every: Vec<&str> = HOLDERS.iter().copied().chain(["label.tags"]).collect();
    let every = with_spoiled(&store, &every, ai_placement);
    let tags = with_spoiled(&store, &["label.tags"], ai_placement);
    let memory = |r: &crate::workload_cmd::AiPlacementRead| {
        (
            r.placement.as_ref().map(|p| (p.peak_bytes, p.sessions)),
            r.processes.clone(),
        )
    };
    let offload =
        |r: &crate::workload_cmd::AiPlacementRead| r.placement.as_ref().and_then(|p| p.offload);
    assert_eq!(
        (
            memory(&tags) == memory(&intact),
            offload(&tags) == offload(&every),
            offload(&intact).is_some() && offload(&intact) != offload(&every),
            (tags.not_read.seconds, tags.offload_not_read.seconds),
            tags.offload_not_read
                .cause
                .as_deref()
                .is_some_and(|c| names_block(c, "label.tags")),
            every.offload_not_read.seconds,
        ),
        (true, true, true, (0, 2 * 3600), true, 0),
        "{intact:?}\n{tags:?}\n{every:?}"
    );
}

/// Item 514: with the second day's chunk of `session.game_listed` spoiled, the game list counts the seconds of the game
/// in the foreground on that day as not read, naming the block, and the others as with the store intact: each second
/// of the game in the foreground is listed, not listed or not read. Before, nothing counted them.
#[test]
fn the_game_list_counts_the_seconds_of_a_block_that_does_not_decode_as_not_read() {
    let store = Seeded::build_with("advice-reads-514-game-list", &mut Rng::new(5146), &[]);
    let listed = |store: &Seeded| {
        let view = store.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::game_listed_with(
            &view,
            &entries,
            (&store.sessions, &store.episodes),
            &mut SeriesReads::last_read(),
        )
        .expect("game list")
        .expect("the series")
    };
    let counted = |l: &crate::advice_cmd::GameList| -> u64 {
        l.games.iter().map(|g| g.listed + g.not_listed).sum()
    };
    let intact = listed(&store);
    let spoiled = with_spoiled(&store, &["session.game_listed"], listed);
    assert_eq!(
        (
            intact.not_read.seconds,
            counted(&spoiled) + spoiled.not_read.seconds,
            counted(&spoiled) < counted(&intact),
            spoiled
                .not_read
                .cause
                .as_deref()
                .is_some_and(|c| names_block(c, "session.game_listed"))
        ),
        (0, counted(&intact), true, true),
        "{intact:?}\n{spoiled:?}"
    );
}

/// Item 514: with the second day's chunk of `gpu.vram.dedicated` spoiled, the VRAM history leaves the second day's
/// seconds of the GAME sessions out of their peaks and counts them (00:00-02:00 and 19:00-24:00), naming the block: the
/// game's peak is the highest reading of its sessions' other seconds. Before, nothing counted them.
#[test]
fn the_vram_history_leaves_out_the_seconds_of_a_block_that_does_not_decode() {
    let store = Seeded::build_with("advice-reads-514-vram", &mut Rng::new(5147), &[]);
    let history = |store: &Seeded| {
        let view = store.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::vram_peaks_with(
            &view,
            &entries,
            (Some(&store.inventory), &store.sessions, &[]),
            &mut SeriesReads::last_read(),
        )
        .expect("VRAM history")
    };
    let spoiled = with_spoiled(&store, &["gpu.vram.dedicated"], history);
    // The highest reading of the GAME sessions' seconds outside the second day, from the store intact.
    let view = store.view();
    let e = view
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "gpu.vram.dedicated")
        .expect("series");
    let highest = [(T0 + 19 * H, DAY2), (DAY2 + DAY, DAY2 + DAY + 2 * H)]
        .iter()
        .flat_map(|(a, b)| view.read_series(e.id, ts(*a), ts(*b)).expect("read").points)
        .filter_map(|p| p.usable())
        .fold(0.0f64, f64::max);
    let expected = vec![perfy_analyze::advice::workload_history::VramPeak {
        workload: Workload::Game,
        image: "game.exe".to_owned(),
        peak_bytes: highest as u64,
        sessions: 2,
    }];
    let intact = history(&store);
    assert_eq!(
        (
            intact.not_read.seconds,
            intact.peaks != expected,
            &spoiled.peaks,
            spoiled.not_read.seconds,
            spoiled
                .not_read
                .cause
                .as_deref()
                .is_some_and(|c| names_block(c, "gpu.vram.dedicated"))
        ),
        (0, true, &expected, 7 * 3600, true),
        "{intact:?}\n{spoiled:?}"
    );
}

/// Item 514 (review 514-robustness-4, BC-2509): with the second day's chunk of a series the cool-start clock reads for
/// that day's all-core runs spoiled (the temperature, the stored reference clock, the temperature limit), one at a
/// time, the clock leaves out the second day's runs, counts them and names the block, and learns from the other runs:
/// what it learns, the runs read and the cool starts are those of the store intact without the second day's runs. The
/// package clock, which it reads only for runs of labels written before the stored reference clock, changes nothing.
/// Before item 514, a run in the block read as a run without its reference, temperature or limit; before its review,
/// the block failed the whole clock, every run of the 30 days with it.
#[test]
fn the_cool_start_clock_leaves_out_the_runs_of_a_block_of_its_series_that_does_not_decode() {
    let store = Seeded::build_with("advice-reads-514-cool", &mut Rng::new(5148), &[]);
    // All-core runs a minute into the hours whose first 20 minutes run CPU_ALL, on each day.
    let run = |t: i64| EpisodeSummary {
        resource: ResourceRef::new(ResourceKind::CpuAll, "CPU"),
        start: ts(t),
        end: ts(t + 600),
        sustained: true,
        tags: Tags::EMPTY,
        workload: None,
        top: Vec::new(),
    };
    let starts: Vec<i64> = (0..3)
        .flat_map(|d| [13, 14, 19, 20, 21, 22].map(|h| T0 + d * DAY + h * H + 60))
        .filter(|t| *t + 600 < END)
        .collect();
    let episodes: Vec<EpisodeSummary> = starts.iter().map(|t| run(*t)).collect();
    let outside: Vec<EpisodeSummary> = starts
        .iter()
        .filter(|t| !(DAY2..DAY2 + DAY).contains(*t))
        .map(|t| run(*t))
        .collect();
    let second_day_runs = episodes.len() - outside.len();
    let cool = |store: &Seeded, episodes: &[EpisodeSummary]| {
        let view = store.view();
        let entries = view.series().expect("catalogue");
        crate::workload_cmd::cool_start_clock(&view, &entries, episodes, ts(WINDOW.0), ts(END))
            .expect("cool-start clock")
    };
    let intact = cool(&store, &episodes);
    let (learned, without) = cool(&store, &outside);
    let got: Vec<(&str, bool, bool)> = ["cpu.tctl", "label.clock.reference", "cpu.htc.limit"]
        .iter()
        .map(|m| {
            let (l, read) = with_spoiled(&store, &[m], |s| cool(s, &episodes));
            (
                *m,
                (l, read.read, read.cool, read.runs, read.not_read)
                    == (
                        learned,
                        without.read,
                        without.cool,
                        episodes.len(),
                        second_day_runs,
                    ),
                read.not_read_cause.is_some_and(|c| names_block(&c, m)),
            )
        })
        .collect();
    let expected: Vec<(&str, bool, bool)> = ["cpu.tctl", "label.clock.reference", "cpu.htc.limit"]
        .iter()
        .map(|m| (*m, true, true))
        .collect();
    assert_eq!(
        (
            learned.is_some() && intact.0 != learned,
            intact.1.not_read,
            got,
            with_spoiled(&store, &["cpu.freq.actual"], |s| cool(s, &episodes)) == intact
        ),
        (true, 0, expected, true),
        "{intact:?}\n{learned:?} {without:?}"
    );
}

/// The label series of the seeded stores, by metric (16).
fn label_metrics(store: &Seeded) -> Vec<String> {
    store
        .view()
        .series()
        .expect("catalogue")
        .into_iter()
        .filter(|e| e.group == LABEL_GROUP.id)
        .map(|e| e.metric)
        .collect()
}

/// The second day's 13:00-13:10, in an AI session.
const TIMELINE_RANGE: (i64, i64) = (DAY2 + 13 * H, DAY2 + 13 * H + 600);

/// `query timeline` per second over `[from, to)` (whole minutes).
fn timeline_text(store: &Seeded, (from, to): (i64, i64)) -> String {
    let minutes = u64::try_from((to - from) / 60).expect("minutes");
    crate::timeline::render_timeline(
        &store.view(),
        minutes,
        ts(to),
        Some(crate::timeline::Per::Second),
    )
    .expect("timeline")
}

/// Whether `text` is the per-second timeline of [`TIMELINE_RANGE`] with every label left out for the second day's
/// block of `metric`: its header, "no label read in the range", the note that names the block, then the episodes and
/// sessions of `intact` (the same range on the store intact).
fn left_out_for(text: &str, metric: &str, intact: &str) -> bool {
    let tail = |t: &str| t.find("episodes (").map(|i| t[i..].to_owned());
    let lines: Vec<&str> = text.lines().take(3).collect();
    let note = format!(
        "note: labels from 2026-10-04T13:00:00Z to 2026-10-04T13:10:00Z not read, left out ({metric}: the block of \
         2026-10-04T00:00:00Z does not decode ("
    );
    matches!(
        lines.as_slice(),
        [header, empty, n] if *header == "labels from 2026-10-04T13:00:00Z to 2026-10-04T13:10:00Z (10 min, per second)"
            && *empty == "no label read in the range"
            && n.starts_with(&note)
            && n.ends_with("))")
    ) && tail(text).is_some()
        && tail(text) == tail(intact)
}

/// Item 514 (BC-977, BC-3321, BC-132): `query timeline` per second reads the label series of the fields it shows (the
/// state, the workload, the reason, the confidence, the tags, the roles and the version of its count line). With the
/// second day's chunk of such a series spoiled, one at a time, the range's labels are left out: the text says "no
/// label read in the range" (not the line of a classifier that did not run) and a note names the block; with the chunk
/// of another series spoiled (the scores, the headroom, the reference clock), the text is that of the store intact.
#[test]
fn query_timeline_leaves_out_only_the_labels_of_a_block_of_a_series_it_shows() {
    let store = Seeded::build_with("advice-reads-514-timeline", &mut Rng::new(5149), &[]);
    let intact = timeline_text(&store, TIMELINE_RANGE);
    let metrics = label_metrics(&store);
    let shown = |m: &str| crate::timeline::run_field(m) || m == "label.version";
    let got: Vec<(&String, bool)> = metrics
        .iter()
        .map(|m| {
            let text = with_spoiled(&store, &[m], |s| timeline_text(s, TIMELINE_RANGE));
            let expected = if shown(m) {
                left_out_for(&text, m, &intact)
            } else {
                text == intact
            };
            (m, expected)
        })
        .collect();
    let expected: Vec<(&String, bool)> = metrics.iter().map(|m| (m, true)).collect();
    let shown_count = metrics.iter().filter(|m| shown(m)).count();
    assert_eq!(
        (
            intact.contains("second(s) labelled; classifier version 1"),
            (metrics.len(), shown_count),
            got
        ),
        (true, (16, 10), expected),
        "{intact}"
    );
}

/// Item 514 (review 514-tests-2): with the `label.tags` chunks of the first and the second day spoiled, a range across
/// their midnight names the first block's span and counts the other block ("1 more stored label block").
#[test]
fn query_timeline_counts_the_other_blocks_not_read() {
    let store = Seeded::build_with("advice-reads-514-timeline-two", &mut Rng::new(5153), &[]);
    let first = store.spoil_at("label.tags", T0);
    let text = with_spoiled(&store, &["label.tags"], |s| {
        timeline_text(s, (DAY2 - 300, DAY2 + 300))
    });
    store.restore_at("label.tags", T0, first);
    let lines: Vec<&str> = text.lines().take(3).collect();
    assert!(
        matches!(
            lines.as_slice(),
            [header, empty, note] if *header == "labels from 2026-10-03T23:55:00Z to 2026-10-04T00:05:00Z (10 min, per \
                second)"
                && *empty == "no label read in the range"
                && note.starts_with(
                    "note: labels from 2026-10-03T23:55:00Z to 2026-10-04T00:00:00Z not read, left out (label.tags: \
                     the block of 2026-10-03T00:00:00Z does not decode ("
                )
                && note.ends_with(")); 1 more stored label block not read")
        ),
        "{text}"
    );
}

/// The pipe's per-second `Timeline` of `[from, to)`.
fn timeline_reply(store: &Seeded, (from, to): (i64, i64)) -> perfy_wire::timeline::TimelineReply {
    crate::ipc::timeline_wire::timeline(
        &store.db,
        &Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
        &perfy_wire::timeline::TimelineRequest {
            from: ts(from),
            to: ts(to),
            per: perfy_wire::timeline::TimelinePer::Second,
            workload: None,
        },
    )
    .expect("timeline")
}

/// Item 514 (review 514-tests-3, BC-3321): the pipe's per-second `Timeline` reads the label series of a run's fields.
/// With the second day's chunk of such a series spoiled, one at a time, the reply has no run in the range and one note
/// that names the block, its episodes, sessions and events those of the store intact; with the chunk of another series
/// spoiled, the reply is that of the store intact. Since protocol 10 (item 531) `TimelineNotRead` also carries the
/// seconds left out as not-read spans, which the window words "Not read".
#[test]
fn the_pipe_timeline_leaves_out_only_the_runs_of_a_block_of_a_series_they_show() {
    let store = Seeded::build_with("advice-reads-514-pipe", &mut Rng::new(5154), &[]);
    let intact = timeline_reply(&store, TIMELINE_RANGE);
    let metrics = label_metrics(&store);
    let note = |m: &str| {
        format!(
            "labels from 2026-10-04T13:00:00Z to 2026-10-04T13:10:00Z not read, left out ({m}: the block of \
             2026-10-04T00:00:00Z does not decode ("
        )
    };
    let got: Vec<(&String, bool)> = metrics
        .iter()
        .map(|m| {
            let reply = with_spoiled(&store, &[m], |s| timeline_reply(s, TIMELINE_RANGE));
            let expected = if crate::timeline::run_field(m) {
                let rest = |r: &perfy_wire::timeline::TimelineReply| {
                    (r.episodes.clone(), r.sessions.clone(), r.events.clone())
                };
                reply.runs.is_empty()
                    && matches!(reply.notes.as_slice(), [n] if n.0.starts_with(&note(m)))
                    && rest(&reply) == rest(&intact)
            } else {
                reply == intact
            };
            (m, expected)
        })
        .collect();
    let expected: Vec<(&String, bool)> = metrics.iter().map(|m| (m, true)).collect();
    let covered: u32 = intact.runs.iter().map(|r| r.seconds).sum();
    assert_eq!(
        (covered > 500, intact.notes.is_empty(), got),
        (true, true, expected),
        "{intact:?}"
    );
}

/// The "stored record:" line of `query explain` at the second day's 13:05.
fn stored_record(store: &Seeded) -> String {
    let text = crate::timeline::render_explain(
        &store.view(),
        ts(DAY2 + 13 * H + 300),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect("explain");
    text.lines()
        .find(|l| l.starts_with("stored record: "))
        .unwrap_or_default()
        .to_owned()
}

/// Item 514 (BC-977, BC-3321): Explain's stored record reads the label series of the fields it prints (the state, the
/// dominant resource's role, the workload, the confidence, the tags and the version). With the second day's chunk of
/// such a series spoiled, one at a time, the record is "not read" naming the block (a `label.tags` block read as a
/// record without tags, a `label.state` block as "none"); with the chunk of another series spoiled (the reason, the
/// scores, the headroom, the reference clock), the line is that of the store intact.
#[test]
fn explain_names_a_stored_record_not_read_only_for_a_series_it_prints() {
    let store = Seeded::build_with("advice-reads-514-explain", &mut Rng::new(5155), &[]);
    let intact = stored_record(&store);
    let printed = |m: &str| {
        matches!(
            m,
            "label.state" | "label.workload" | "label.confidence" | "label.tags" | "label.version"
        ) || crate::timeline::role_field(m)
    };
    let metrics = label_metrics(&store);
    let got: Vec<(&String, bool)> = metrics
        .iter()
        .map(|m| {
            let line = with_spoiled(&store, &[m], stored_record);
            let expected = if printed(m) {
                line.starts_with(&format!(
                    "stored record: not read ({m}: the block of 2026-10-04T00:00:00Z does not decode ("
                ))
            } else {
                line == intact
            };
            (m, expected)
        })
        .collect();
    let expected: Vec<(&String, bool)> = metrics.iter().map(|m| (m, true)).collect();
    assert_eq!(
        (
            intact.starts_with("stored record: ") && !intact.contains("not read"),
            got
        ),
        (true, expected),
        "{intact}"
    );
}

/// Item 514 (review 514-tests-7): the evaluation's Inputs paragraph names the seconds each reader left out because a
/// stored block does not decode, with the block: the second day's `gpu.vram.dedicated` (the VRAM history's GAME
/// seconds, 00:00-02:00 and 19:00-24:00), `session.game_listed` (the game list) and `gpu.proc.first.local` (the
/// game VRAM and the AI placement), and the first day's `label.tags` (the AI placement's offload medians).
#[test]
fn the_inputs_paragraph_names_the_seconds_left_out_by_a_block_that_does_not_decode() {
    let store = Seeded::build_with(
        "advice-reads-514-inputs",
        &mut Rng::new(5156),
        &[
            "gpu.vram.dedicated",
            "session.game_listed",
            "gpu.proc.first.local",
        ],
    );
    let _tags = store.spoil_at("label.tags", T0);
    let e =
        crate::advice_cmd::evaluate_bounded(&store.view(), ts(END), None, &StressHours::default())
            .expect("advice");
    let line = |start: &str| {
        e.inputs
            .lines()
            .find(|l| l.starts_with(start))
            .unwrap_or_default()
            .to_owned()
    };
    let block = |metric: &str, day: &str| {
        format!("left out ({metric}: the block of {day}T00:00:00Z does not decode (")
    };
    let vram = line(
        "  peak VRAM per main process (gaming sessions) and per AI process (local AI sessions): ",
    );
    let listed =
        line("  Windows game list for the misplaced games, while each had the foreground: ");
    let ai = line("  GPU memory of the AI processes: ");
    let offload = line("  GPU memory of the AI processes while offloaded: ");
    let game = line("  GPU memory of the games' main processes: ");
    assert_eq!(
        (
            vram.contains(&format!(
                "; 25200 s not read, {}",
                block("gpu.vram.dedicated", "2026-10-04")
            )),
            listed.contains(&format!(
                " s not read, {}",
                block("session.game_listed", "2026-10-04")
            )),
            ai.contains(&format!(
                ": 7200 s of the AI sessions not read, {}",
                block("gpu.proc.first.local", "2026-10-04")
            )),
            offload.contains(&format!(
                ": 7200 s of the AI sessions whose tags were not read, {}",
                block("label.tags", "2026-10-03")
            )),
            game.contains(&format!(
                ": 25200 s of their sessions not read, {}",
                block("gpu.proc.first.local", "2026-10-04")
            )),
        ),
        (true, true, true, true, true),
        "{}",
        e.inputs
    );
}

// Item 529 (QUARANTINE-CHUNKS, BC-977): a chunk the daily job moved to quarantine reads as one that does not decode.
// Each reader of item 514 reads the store with the second day's chunk of one of its series spoiled in place, then the
// same chunk moved to quarantine (`quarantine::move_row`), against the store intact: the two reads give the same result,
// but the causes, which say "does not decode and was moved to quarantine". Before, a moved chunk read as samples
// without a value: its seconds read as seconds without the series, as the store intact never reads them.

/// `read` of `store` intact, with the second day's chunk of `metric` spoiled in place, and with that chunk moved to
/// quarantine, each as text; the third without the words the quarantine adds to the causes.
fn quarantined_reads<T: std::fmt::Debug>(
    store: &Seeded,
    metric: &str,
    read: impl Fn(&Seeded) -> T,
) -> (String, String, String) {
    let intact = format!("{:?}", read(store));
    let data = store.spoil(metric);
    let spoiled = format!("{:?}", read(store));
    let moved = store.quarantine(metric);
    let quarantined = format!("{:?}", read(store))
        .replace(" and was moved to quarantine", "")
        .replace("quarantined: true", "quarantined: false");
    store.unquarantine(moved, data);
    (intact, spoiled, quarantined)
}

/// [`quarantined_reads`] for each series of `metrics`: per series, whether the spoiled read differs from the intact
/// one, and the quarantined read against the spoiled one.
fn read_as_spoiled<T: std::fmt::Debug>(
    store: &Seeded,
    metrics: &[&str],
    read: impl Fn(&Seeded) -> T,
) -> Vec<(String, bool, bool)> {
    metrics
        .iter()
        .map(|m| {
            let (intact, spoiled, quarantined) = quarantined_reads(store, m, &read);
            ((*m).to_owned(), spoiled != intact, quarantined == spoiled)
        })
        .collect()
}

/// What [`read_as_spoiled`] gives when every quarantined read is the spoiled one and differs from the intact one.
fn as_spoiled(metrics: &[&str]) -> Vec<(String, bool, bool)> {
    metrics
        .iter()
        .map(|m| ((*m).to_owned(), true, true))
        .collect()
}

/// Item 529: the cross scan counts the hours of a quarantined label chunk as unreadable and names it, as for a chunk
/// that does not decode in place.
#[test]
fn the_cross_scan_reads_a_quarantined_label_chunk_as_unreadable() {
    let store = Seeded::build_with("advice-reads-529-scan", &mut Rng::new(5291), &[]);
    let metrics = ["label.tags", "label.state"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, |s| scan_parts(s, &StressHours::default())),
        as_spoiled(&metrics)
    );
}

/// Item 529: the cross scan's clocks and limits take a quarantined clock, temperature or limit chunk as a read error.
#[test]
fn the_cross_scan_takes_a_quarantined_clock_chunk_as_a_read_error() {
    let store = Seeded::build_with("advice-reads-529-clocks", &mut Rng::new(5292), &[]);
    let metrics = ["cpu.freq.actual", "cpu.htc.limit"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, |s| scan_parts(s, &StressHours::default())),
        as_spoiled(&metrics)
    );
}

/// Item 529: the GAME seconds leave out the day of a quarantined chunk of their series, as for one that does not decode
/// in place, and the headroom leaves its seconds out.
#[test]
fn the_game_seconds_leave_out_the_day_of_a_quarantined_chunk() {
    let store = Seeded::build_with("advice-reads-529-one-pass", &mut Rng::new(5293), &[]);
    let metrics = ["label.state", "label.workload", "label.tags", "power.ac"];
    let read = |s: &Seeded| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        one_pass(s, &view, &entries)
    };
    assert_eq!(
        read_as_spoiled(&store, &metrics, read),
        as_spoiled(&metrics)
    );
}

/// Item 529 (review 529-robustness-1, AGENTS.md section 15): a quarantined `label.workload` block of one day leaves that
/// day out of the GAME seconds and counts the other days as the store intact does, the block named in the Inputs
/// paragraph's line. Before, the GAME seconds of the whole window were a read error for as long as the block's
/// quarantine row stayed in the window (30 days), where a block that does not decode in place is moved by the next
/// daily job.
#[test]
fn a_quarantined_workload_block_leaves_the_other_days_game_seconds_as_intact() {
    let store = Seeded::build_with("advice-reads-529-game-days", &mut Rng::new(5306), &[]);
    let view = store.view();
    let entries = view.series().expect("catalogue");
    let second = perfy_analyze::advice::date::Date::of(ts(DAY2));
    let mut other_days = game_days();
    other_days.remove(&second);
    let intact = one_pass_on(&store, &view, &entries, &other_days)
        .expect("one pass")
        .1
        .expect("the GAME seconds")
        .0;
    drop(view);
    store.spoil("label.workload");
    store.quarantine("label.workload");
    let view = store.view();
    let (game, read) = one_pass(&store, &view, &entries)
        .expect("one pass")
        .1
        .expect("the GAME seconds of the other days");
    let notes = crate::workload_cmd::ReadNotes {
        game_displays: read.clone(),
        ..crate::workload_cmd::ReadNotes::default()
    };
    let line = crate::workload_cmd::notes_lines(&notes);
    assert_eq!(
        (
            game == intact,
            read.days_left_out,
            line.starts_with(
                "  GAME seconds (refresh rate Windows ran, power source, headroom per game): 1 day left out, a \
                 block of their labels or readings did not read (label.workload: the block of 2026-10-04T00:00:00Z \
                 does not decode and was moved to quarantine ("
            )
        ),
        (true, 1, true),
        "{line}"
    );
}

/// Item 529: the game VRAM leaves out and counts the seconds of a quarantined holder chunk.
#[test]
fn the_game_vram_leaves_out_the_seconds_of_a_quarantined_holder_chunk() {
    let store = Seeded::build_with("advice-reads-529-game-vram", &mut Rng::new(5294), &[]);
    let metrics = ["gpu.proc.first.local", "gpu.proc.second.pid"];
    let read = |s: &Seeded| (game_vram(s), game_vram_cause(s));
    assert_eq!(
        read_as_spoiled(&store, &metrics, read),
        as_spoiled(&metrics)
    );
}

/// Item 529: the AI placement leaves out the seconds of a quarantined holder chunk, and those of a quarantined
/// `label.tags` chunk from its offload medians only.
#[test]
fn the_ai_placement_leaves_out_the_seconds_of_a_quarantined_chunk() {
    let store = Seeded::build_with("advice-reads-529-ai", &mut Rng::new(5295), &[]);
    let metrics = ["gpu.proc.first.local", "label.tags"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, ai_placement),
        as_spoiled(&metrics)
    );
}

/// The game list of the seeded store's misplaced games.
fn game_list(store: &Seeded) -> crate::advice_cmd::GameList {
    let view = store.view();
    let entries = view.series().expect("catalogue");
    crate::advice_cmd::game_listed_with(
        &view,
        &entries,
        (&store.sessions, &store.episodes),
        &mut SeriesReads::last_read(),
    )
    .expect("game list")
    .expect("the series")
}

/// Item 529: the game list counts the seconds of a quarantined `session.game_listed` chunk as not read.
#[test]
fn the_game_list_counts_the_seconds_of_a_quarantined_chunk_as_not_read() {
    let store = Seeded::build_with("advice-reads-529-game-list", &mut Rng::new(5296), &[]);
    let metrics = ["session.game_listed"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, game_list),
        as_spoiled(&metrics)
    );
}

/// Item 529: the VRAM history leaves out and counts the seconds of a quarantined `gpu.vram.dedicated` chunk.
#[test]
fn the_vram_history_leaves_out_the_seconds_of_a_quarantined_chunk() {
    let store = Seeded::build_with("advice-reads-529-vram", &mut Rng::new(5297), &[]);
    let metrics = ["gpu.vram.dedicated"];
    let read = |s: &Seeded| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::vram_peaks_with(
            &view,
            &entries,
            (Some(&s.inventory), &s.sessions, &[]),
            &mut SeriesReads::last_read(),
        )
        .expect("VRAM history")
    };
    assert_eq!(
        read_as_spoiled(&store, &metrics, read),
        as_spoiled(&metrics)
    );
}

/// Item 529: the cool-start clock leaves out the runs of a quarantined chunk of its series.
#[test]
fn the_cool_start_clock_leaves_out_the_runs_of_a_quarantined_chunk() {
    let store = Seeded::build_with("advice-reads-529-cool", &mut Rng::new(5298), &[]);
    // All-core runs a minute into the hours whose first 20 minutes run CPU_ALL, on each day.
    let episodes: Vec<EpisodeSummary> = (0..3)
        .flat_map(|d| [13, 14, 19, 20, 21, 22].map(|h| T0 + d * DAY + h * H + 60))
        .filter(|t| *t + 600 < END)
        .map(|t| EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::CpuAll, "CPU"),
            start: ts(t),
            end: ts(t + 600),
            sustained: true,
            tags: Tags::EMPTY,
            workload: None,
            top: Vec::new(),
        })
        .collect();
    let metrics = ["cpu.tctl", "label.clock.reference"];
    let read = |s: &Seeded| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::workload_cmd::cool_start_clock(&view, &entries, &episodes, ts(WINDOW.0), ts(END))
            .expect("cool-start clock")
    };
    assert_eq!(
        read_as_spoiled(&store, &metrics, read),
        as_spoiled(&metrics)
    );
}

/// Item 529: `query timeline` per second leaves out the labels of a quarantined chunk of a series it shows, with a note
/// that names the block.
#[test]
fn query_timeline_leaves_out_the_labels_of_a_quarantined_chunk() {
    let store = Seeded::build_with("advice-reads-529-timeline", &mut Rng::new(5299), &[]);
    let metrics = ["label.tags"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, |s| timeline_text(s, TIMELINE_RANGE)),
        as_spoiled(&metrics)
    );
}

/// Item 529: the pipe's per-second `Timeline` leaves out the runs of a quarantined chunk of a series they show.
#[test]
fn the_pipe_timeline_leaves_out_the_runs_of_a_quarantined_chunk() {
    let store = Seeded::build_with("advice-reads-529-pipe", &mut Rng::new(5300), &[]);
    let metrics = ["label.state"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, |s| timeline_reply(s, TIMELINE_RANGE)),
        as_spoiled(&metrics)
    );
}

/// Item 529: Explain's stored record is "not read" for a quarantined chunk of a series it prints.
#[test]
fn explain_names_a_stored_record_of_a_quarantined_chunk_as_not_read() {
    let store = Seeded::build_with("advice-reads-529-explain", &mut Rng::new(5301), &[]);
    let metrics = ["label.tags"];
    assert_eq!(
        read_as_spoiled(&store, &metrics, stored_record),
        as_spoiled(&metrics)
    );
}

/// The seconds and the thermal-limit seconds of the stored L1 label rollups of `store` in `[from, to)` (s).
fn rollup_seconds(store: &Seeded, (from, to): (i64, i64)) -> (u64, u64) {
    let read = store
        .view()
        .label_rollups(Level::L1, ts(from), ts(to))
        .expect("label rollups");
    let thermal = Tag::ThermalLimit as u8;
    read.days
        .iter()
        .flat_map(|r| r.buckets.iter().map(move |b| (r.bucket_start(b), b)))
        .filter(|(t, _)| *t >= ts(from) && *t < ts(to))
        .fold((0, 0), |(s, th), (_, b)| {
            let tagged: u32 = b
                .tags
                .iter()
                .filter(|(bit, _)| *bit == thermal)
                .map(|(_, n)| *n)
                .sum();
            (s + u64::from(b.seconds), th + u64::from(tagged))
        })
}

/// The stored L1 label rollups of `store` in `[from, to)` (s), whole: each day's resources and its buckets there (review
/// 529-tests-7: the seconds and thermal-limit seconds alone did not show the rest of a bucket).
fn rollup_buckets(store: &Seeded, (from, to): (i64, i64)) -> String {
    let read = store
        .view()
        .label_rollups(Level::L1, ts(from), ts(to))
        .expect("label rollups");
    let days: Vec<_> = read
        .days
        .iter()
        .map(|r| {
            let buckets: Vec<_> = r
                .buckets
                .iter()
                .filter(|b| r.bucket_start(b) >= ts(from) && r.bucket_start(b) < ts(to))
                .collect();
            format!("{:?} {buckets:?}", r.resources)
        })
        .collect();
    format!("{days:?}")
}

/// The thermal-limit seconds the cross scan read on the second day (every workload).
fn day2_thermal(days: &[perfy_analyze::advice::workload_rules::CrossDay]) -> u64 {
    second_day(days).iter().map(|d| d.thermal_read).sum()
}

/// Item 529, through a real daily job: with the second day's 00:00 `label.tags` chunk spoiled before the job, the job
/// moves it to quarantine with its series and block end (the label group's next block starts at 12:00), and writes
/// that day's label rollups without the block's seconds, as unknown, where it wrote them as seconds without a tag; the
/// cross scan counts the block's two hours with data (00 and 01) as unreadable and names the moved block, and reads the
/// other days as on the store intact; the rest of the day's stored rollups are those of the store intact, bucket for
/// bucket. Before, the moved chunk read as seconds without a tag:
/// no hour unreadable, no error, and those hours' GAME seconds without a thermal-limit second.
#[test]
fn a_label_chunk_the_daily_job_moved_to_quarantine_is_unread_and_left_out_of_the_rollups() {
    let intact = Seeded::build_with("advice-reads-529-daily-intact", &mut Rng::new(5302), &[]);
    let moved = Seeded::build_full(
        "advice-reads-529-daily",
        &mut Rng::new(5302),
        &[],
        Some("label.tags"),
    );
    let tags = moved
        .view()
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "label.tags")
        .expect("series");
    // Per quarantine row: its origin, its start, and its group, series and block end.
    type Place = (Option<i64>, Option<i64>, Option<i64>);
    let quarantined: Vec<(String, i64, Place)> = open(&moved.db, Access::ReadOnly)
        .expect("open")
        .prepare("SELECT origin, ts, sample_group, series, block_end FROM quarantine ORDER BY id")
        .expect("prepare")
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?, r.get(4)?)))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let (intact_days, intact_read) = scan_parts(&intact, &StressHours::default());
    let (days, read) = scan_parts(&moved, &StressHours::default());
    let block = (DAY2, DAY2 + 12 * H);
    let rest = (DAY2 + 12 * H, DAY2 + DAY);
    assert_eq!(
        (
            quarantined,
            (read.unreadable, intact_read.unreadable),
            read.error.as_deref().is_some_and(|e| e.starts_with(
                "labels: label.tags: the block of 2026-10-04T00:00:00Z does not decode and was moved to \
                 quarantine ("
            )),
            other_days(&days) == other_days(&intact_days),
            rollup_seconds(&moved, block),
            rollup_buckets(&moved, rest) == rollup_buckets(&intact, rest),
        ),
        (
            vec![(
                "raw_chunk".to_owned(),
                DAY2 * 1_000_000,
                (
                    Some(i64::from(LABEL_GROUP.id.0)),
                    Some(i64::from(tags.id.0)),
                    Some((DAY2 + 12 * H) * 1_000_000)
                )
            )],
            (2, 0),
            true,
            true,
            (0, 0),
            true,
        ),
        "intact: {:?} s and {:?} thermal-limit s in the block, day 2 thermal-limit s read {} (intact {})",
        rollup_seconds(&intact, block),
        rollup_seconds(&intact, block).1,
        day2_thermal(&days),
        day2_thermal(&intact_days),
    );
}

/// Item 529 (review 529-correctness-1, BC-3491, BC-3492): a chunk of a label series the cross scan does not read, moved
/// to quarantine by a real daily job, leaves the scan as on the store intact. A `label.confidence` block leaves its
/// seconds in the label rollups (only the confidence is unknown); a `label.role.gpu` block leaves them out (the GPU may
/// have been the dominant resource), and the scan reads its two hours with data from the labels, which it reads whole.
/// Before, any input's block left its seconds out of the rollups, and the scan, which adds only the hours of the series
/// it reads, dropped those hours unnamed: 20 hours of 22, none unreadable, 1 467 thermal-limit seconds lost.
#[test]
fn label_chunks_the_scan_does_not_read_moved_by_the_daily_job_leave_the_cross_scan_as_intact() {
    let intact = Seeded::build_with(
        "advice-reads-529-unscanned-intact",
        &mut Rng::new(5302),
        &[],
    );
    let intact_scan = format!("{:?}", scan_parts(&intact, &StressHours::default()));
    let block = (DAY2, DAY2 + 12 * H);
    let mut got = Vec::new();
    for metric in ["label.confidence", "label.role.gpu"] {
        let moved = Seeded::build_full(
            &format!("advice-reads-529-unscanned-{metric}"),
            &mut Rng::new(5302),
            &[],
            Some(metric),
        );
        let rows: i64 = open(&moved.db, Access::ReadOnly)
            .expect("open")
            .query_row("SELECT count(*) FROM quarantine", [], |r| r.get(0))
            .expect("quarantine rows");
        got.push((
            metric,
            rows,
            format!("{:?}", scan_parts(&moved, &StressHours::default())) == intact_scan,
            rollup_seconds(&moved, block) == rollup_seconds(&intact, block),
        ));
    }
    assert_eq!(
        got,
        [
            ("label.confidence", 1, true, true),
            ("label.role.gpu", 1, true, false)
        ]
    );
}

/// Item 529 (review 529-correctness-2): a label chunk moved to quarantine after its day's label rollups were written
/// (as an upgrade's blob rewrite moves one of an old day) adds no hour to the cross scan: the rollups hold the block's
/// seconds, so the scan finds its hours there, and an hour it does not rank holds nothing it looks for. Before, every
/// hour with ticks of the block was added, counted a second time when it was ranked beyond the scan's bound, and taken
/// as unreadable.
#[test]
fn a_label_chunk_moved_after_its_days_rollups_adds_no_hour_to_the_cross_scan() {
    let store = Seeded::build_with("advice-reads-529-moved-later", &mut Rng::new(5303), &[]);
    store.spoil("label.tags");
    store.quarantine("label.tags");
    let view = store.view();
    let entries = view.series().expect("catalogue");
    let rollups = view
        .label_rollups(Level::L1, ts(WINDOW.0), ts(WINDOW.1))
        .expect("label rollups");
    let rows: i64 = open(&store.db, Access::ReadOnly)
        .expect("open")
        .query_row("SELECT count(*) FROM quarantine", [], |r| r.get(0))
        .expect("quarantine rows");
    let left =
        crate::workload_cmd::quarantined_label_hours(&view, &entries, &rollups.days, |_| true)
            .expect("hours");
    assert_eq!((rows, left.len()), (1, 0));
}

/// Spoils the label group's ticks row of the second day's compacted block in place: its last byte (in its checksum)
/// flipped. Returns the row as a read of `label.state` reports it.
fn spoil_label_ticks(store: &Seeded) -> perfy_store::quarantine::CorruptRow {
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let (id, mut data): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT id, data FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
            (i64::from(LABEL_GROUP.id.0), DAY2 * 1_000_000),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("ticks row");
    if let Some(last) = data.last_mut() {
        *last ^= 0xFF;
    }
    conn.execute("UPDATE raw_ticks SET data = ?1 WHERE id = ?2", (data, id))
        .expect("spoil");
    drop(conn);
    let view = store.view();
    let state = view
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == "label.state")
        .expect("series");
    view.read_series(state.id, ts(DAY2), ts(DAY2 + DAY))
        .expect("read")
        .corrupt
        .into_iter()
        .find(|c| c.origin == perfy_store::quarantine::Origin::RawTicks)
        .expect("the spoiled ticks row")
}

/// Item 529 (review 529-tests-2): the cross scan reads the label group's ticks row moved to quarantine as a ticks row
/// that does not decode in place: every label series it reads loses the block's ticks, and the quarantine row of the
/// group names the block for each of them (`advice_reads::unread_spans`, the ticks rows of `raw_blocks_of`). Without
/// them, the block's hours read as hours without a label.
#[test]
fn the_cross_scan_reads_a_quarantined_label_ticks_row_as_one_that_does_not_decode() {
    let store = Seeded::build_with("advice-reads-529-ticks", &mut Rng::new(5304), &[]);
    let intact = format!("{:?}", scan_parts(&store, &StressHours::default()));
    let row = spoil_label_ticks(&store);
    let spoiled = format!("{:?}", scan_parts(&store, &StressHours::default()));
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let moved = perfy_store::quarantine::move_row(&conn, &row).expect("move");
    drop(conn);
    let quarantined = format!("{:?}", scan_parts(&store, &StressHours::default()))
        .replace(" and was moved to quarantine", "")
        .replace("quarantined: true", "quarantined: false");
    assert_eq!(
        (moved.is_some(), spoiled != intact, quarantined == spoiled),
        (true, true, true)
    );
}

/// Item 529 (review 529-tests-2): a block whose chunk of a series and whose ticks row were both moved to quarantine is
/// one span of that series' unknown samples, not two (`advice_reads::unread_spans`), and so is a block whose newest tick
/// a reader of the newest sample meets (`advice_reads::quarantined_at`, through the ticks row alone).
#[test]
fn a_block_whose_chunk_and_ticks_row_were_moved_is_one_unknown_span() {
    let store = Seeded::build_with("advice-reads-529-one-span", &mut Rng::new(5305), &[]);
    store.spoil("label.tags");
    store.quarantine("label.tags");
    let row = spoil_label_ticks(&store);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    perfy_store::quarantine::move_row(&conn, &row)
        .expect("move")
        .expect("moved");
    drop(conn);
    let view = store.view();
    let entries = view.series().expect("catalogue");
    let of = |metric: &str| {
        entries
            .iter()
            .find(|e| e.metric == metric)
            .expect("series")
            .clone()
    };
    let range = (ts(DAY2), ts(DAY2 + DAY));
    let spans = |e: &SeriesEntry| {
        crate::advice_reads::unread_spans(&view, e, &[], range)
            .expect("spans")
            .into_iter()
            .map(|u| (u.from, u.to))
            .collect::<Vec<_>>()
    };
    let day = (DAY2 * 1_000_000, (DAY2 + DAY) * 1_000_000);
    let state_at = crate::advice_reads::quarantined_at(&view, &of("label.state"), ts(DAY2 + H))
        .expect("quarantined block")
        .map(|q| (q.ts.micros(), q.end.micros()));
    assert_eq!(
        (
            spans(&of("label.tags")),
            spans(&of("label.state")),
            state_at
        ),
        (vec![day], vec![day], Some(day))
    );
}

// Item 531 (TIMELINE-NOT-READ, BC-977, BC-3492): the pipe's `TimelineNotRead` carries the spans whose stored labels were
// not read, so that the window says "Not read" there instead of drawing a gap.

/// The pipe's `TimelineNotRead` of `[from, to)` at `per`.
fn timeline_not_read(
    store: &Seeded,
    (from, to): (i64, i64),
    per: perfy_wire::timeline::TimelinePer,
) -> perfy_wire::timeline::TimelineNotRead {
    crate::ipc::timeline_wire::timeline_not_read(
        &store.db,
        &Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
        &perfy_wire::timeline::TimelineRequest {
            from: ts(from),
            to: ts(to),
            per,
            workload: None,
        },
    )
    .expect("timeline")
}

/// The not-read spans of `r` (s) with their cause, and the count left out.
fn not_read_of(
    r: &perfy_wire::timeline::TimelineNotRead,
) -> (Vec<(i64, i64, perfy_wire::timeline::NotReadCause)>, u32) {
    (
        r.not_read
            .iter()
            .map(|s| {
                (
                    s.from.micros() / 1_000_000,
                    s.to.micros() / 1_000_000,
                    s.cause,
                )
            })
            .collect(),
        r.not_read_left_out,
    )
}

/// The stretches the runs of `r` cover (s), touching runs joined.
fn covered(r: &perfy_wire::timeline::TimelineReply) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for run in &r.runs {
        let (a, b) = (run.from.micros() / 1_000_000, run.to.micros() / 1_000_000);
        match out.last_mut() {
            Some(last) if last.1 == a => last.1 = b,
            _ => out.push((a, b)),
        }
    }
    out
}

/// The second day's 00:00-06:00: the end of a GAME session (00:00-02:00, ticks each second with a seeded 1 % missing),
/// then no tick until 13:00.
const NIGHT: (i64, i64) = (DAY2, DAY2 + 6 * H);

/// Item 531: with the second day's `label.tags` chunk spoiled in place, the per-second reply has no run in the night,
/// and its not-read spans are the stretches the runs of the store intact cover (00:00-02:00 less the seconds without a
/// tick), each "does not decode"; the hours without a tick stay a gap. The store intact has none.
#[test]
fn the_not_read_spans_of_a_label_block_that_does_not_decode_are_its_seconds_with_a_tick() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let store = Seeded::build_with("advice-reads-531-in-place", &mut Rng::new(5310), &[]);
    let intact = timeline_not_read(&store, NIGHT, TimelinePer::Second);
    let spoiled = with_spoiled(&store, &["label.tags"], |s| {
        timeline_not_read(s, NIGHT, TimelinePer::Second)
    });
    let expected: Vec<(i64, i64, NotReadCause)> = covered(&intact.reply)
        .into_iter()
        .map(|(a, b)| (a, b, NotReadCause::Undecodable))
        .collect();
    let extent = |c: &[(i64, i64)]| c.first().map(|f| f.0).zip(c.last().map(|l| l.1));
    assert_eq!(
        (
            not_read_of(&intact),
            extent(&covered(&intact.reply)),
            spoiled.reply.runs.len(),
            not_read_of(&spoiled),
        ),
        (
            (Vec::new(), 0),
            Some((DAY2, DAY2 + 2 * H)),
            0,
            (expected, 0)
        )
    );
}

/// Item 531: with that chunk moved to quarantine, the spans are those of the chunk spoiled in place, each "moved to
/// quarantine".
#[test]
fn the_not_read_spans_of_a_quarantined_label_chunk_name_the_quarantine() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let store = Seeded::build_with("advice-reads-531-moved", &mut Rng::new(5311), &[]);
    let data = store.spoil("label.state");
    let spoiled = timeline_not_read(&store, NIGHT, TimelinePer::Second);
    let moved = store.quarantine("label.state");
    let quarantined = timeline_not_read(&store, NIGHT, TimelinePer::Second);
    store.unquarantine(moved, data);
    let (spans, left) = not_read_of(&spoiled);
    let as_moved: Vec<(i64, i64, NotReadCause)> = spans
        .iter()
        .map(|(a, b, _)| (*a, *b, NotReadCause::Quarantined))
        .collect();
    assert_eq!(
        (
            spans.is_empty(),
            spans.iter().all(|s| s.2 == NotReadCause::Undecodable),
            quarantined.reply.runs.len(),
            not_read_of(&quarantined),
        ),
        (false, true, 0, (as_moved, left))
    );
}

/// Item 531 (BC-3492): per minute over the second day, a `label.tags` chunk the daily job moved to quarantine left its
/// block's seconds out of the stored rollups: the reply's one not-read span is the block's minutes with a tick
/// (00:00-02:00, not the hours to the block's end at 12:00 without a tick), "moved to quarantine", with the note that
/// names the block, and `query timeline` per minute prints the same note. On the store intact, and with the chunk
/// spoiled after its day's rollups were written (they hold its seconds), the reply has no span.
#[test]
fn the_per_minute_view_names_the_minutes_the_rollups_left_out_as_not_read() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let day = (DAY2, DAY2 + DAY);
    let intact = Seeded::build_with("advice-reads-531-minute-intact", &mut Rng::new(5302), &[]);
    let moved = Seeded::build_full(
        "advice-reads-531-minute",
        &mut Rng::new(5302),
        &[],
        Some("label.tags"),
    );
    let after = with_spoiled(&intact, &["label.tags"], |s| {
        timeline_not_read(s, day, TimelinePer::Minute)
    });
    let reply = timeline_not_read(&moved, day, TimelinePer::Minute);
    let note = "labels from 2026-10-04T00:00:00Z to 2026-10-04T02:00:00Z not read, left out (label.tags: the block of \
                2026-10-04T00:00:00Z does not decode and was moved to quarantine (";
    let text = crate::timeline::render_timeline(
        &moved.view(),
        24 * 60,
        ts(DAY2 + DAY),
        Some(crate::timeline::Per::Minute),
    )
    .expect("timeline");
    assert_eq!(
        (
            not_read_of(&timeline_not_read(&intact, day, TimelinePer::Minute)),
            not_read_of(&after),
            not_read_of(&reply),
            reply.reply.notes.iter().any(|n| n.0.starts_with(note)),
            text.contains(&format!("note: {note}")),
        ),
        (
            (Vec::new(), 0),
            (Vec::new(), 0),
            (vec![(DAY2, DAY2 + 2 * H, NotReadCause::Quarantined)], 0),
            true,
            true,
        ),
        "{:?}\n{text}",
        reply.reply.notes
    );
}

/// The second day's 03:00-06:00: inside the tail of its 00:00 label block (ticks 00:00-02:00, none until 13:00).
const TAIL: (i64, i64) = (DAY2 + 3 * H, DAY2 + 6 * H);

/// Review 531-correctness-1 (BC-3577): a per-second range that lies in the tail of a label block without a tick gives
/// no not-read span, with the block's `label.tags` chunk spoiled in place or moved to quarantine, as on the store
/// intact: its seconds were not recorded. Before, the span cut to the range went out whole as "Not read".
#[test]
fn a_per_second_range_in_a_block_tail_without_a_tick_has_no_not_read_span() {
    use perfy_wire::timeline::TimelinePer;
    let store = Seeded::build_with("advice-reads-531-tail", &mut Rng::new(5312), &[]);
    let intact = timeline_not_read(&store, TAIL, TimelinePer::Second);
    let data = store.spoil("label.tags");
    let spoiled = timeline_not_read(&store, TAIL, TimelinePer::Second);
    let moved = store.quarantine("label.tags");
    let quarantined = timeline_not_read(&store, TAIL, TimelinePer::Second);
    store.unquarantine(moved, data);
    let none = || (Vec::new(), 0);
    assert_eq!(
        (
            not_read_of(&intact),
            not_read_of(&spoiled),
            spoiled.reply.notes.clone(),
            not_read_of(&quarantined),
        ),
        (none(), none(), intact.reply.notes.clone(), none())
    );
}

/// Review 531-wording-4: the per-second note names the seconds left out, as the spans do: over the night with the
/// `label.tags` chunk spoiled, from 00:00 to the end of the last span (the block's ticks end at 02:00), not to the
/// range's end at 06:00, and one block.
#[test]
fn the_per_second_note_names_the_seconds_left_out() {
    use perfy_wire::timeline::TimelinePer;
    let store = Seeded::build_with("advice-reads-531-note", &mut Rng::new(5313), &[]);
    let spoiled = with_spoiled(&store, &["label.tags"], |s| {
        timeline_not_read(s, NIGHT, TimelinePer::Second)
    });
    let last = spoiled.not_read.last().map(|s| s.to);
    let note = format!(
        "labels from 2026-10-04T00:00:00Z to {} not read, left out (label.tags: the block of 2026-10-04T00:00:00Z does \
         not decode (",
        last.map(crate::format::utc).unwrap_or_default()
    );
    assert_eq!(
        (
            last.is_some_and(|t| t.micros() <= (DAY2 + 2 * H) * 1_000_000),
            spoiled
                .reply
                .notes
                .iter()
                .filter(|n| n.0.starts_with(&note))
                .count(),
            spoiled
                .reply
                .notes
                .iter()
                .any(|n| n.0.contains("more stored label block")),
        ),
        (true, 1, false),
        "{:?}",
        spoiled.reply.notes
    );
}

/// Review 531-correctness-2 (BC-3577): per minute, with the `label.tags` chunk of the second day's 00:00 block moved by
/// the daily job before its rollups, a range that starts after the block's last tick gives no span (before: the whole
/// range, "moved to quarantine"), while the whole day gives the block's minutes with a tick.
#[test]
fn a_per_minute_range_in_a_block_tail_without_a_tick_has_no_not_read_span() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let moved = Seeded::build_full(
        "advice-reads-531-minute-tail",
        &mut Rng::new(5302),
        &[],
        Some("label.tags"),
    );
    assert_eq!(
        (
            not_read_of(&timeline_not_read(&moved, TAIL, TimelinePer::Minute)),
            not_read_of(&timeline_not_read(
                &moved,
                (DAY2, DAY2 + DAY),
                TimelinePer::Minute
            )),
        ),
        (
            (Vec::new(), 0),
            (vec![(DAY2, DAY2 + 2 * H, NotReadCause::Quarantined)], 0)
        )
    );
}

/// Deletes the raw rows of the day that starts at `day` (s), chunks and ticks rows, with the statements of the daily
/// job's raw retention (`perfy_store::jobs`, one day at a time); the quarantine rows and the rollups stay, as they do
/// there (the history and L1 tiers outlive the raw one).
fn delete_raw_day(store: &Seeded, day: i64) {
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let range = (day * 1_000_000, (day + DAY) * 1_000_000);
    let chunks = conn
        .execute(
            "DELETE FROM raw_chunk WHERE series IN (SELECT id FROM series) AND block_start >= ?1 AND block_start < ?2",
            range,
        )
        .expect("chunks");
    let ticks = conn
        .execute(
            "DELETE FROM raw_ticks WHERE block_start >= ?1 AND block_start < ?2",
            range,
        )
        .expect("ticks");
    assert!(chunks > 0 && ticks > 0, "raw rows deleted");
}

/// Deletes the numeric rollups of `levels` (seconds: 60, 3600) of the day that starts at `day` (s), as the daily job's
/// minute and history retentions delete them; the label rollups stay.
fn delete_rollup_day(store: &Seeded, day: i64, levels: &[i64]) {
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    for level in levels {
        let n = conn
            .execute(
                "DELETE FROM rollup WHERE level = ?1 AND day = ?2",
                (level, day * 1_000_000),
            )
            .expect("rollups");
        assert!(n > 0, "rollups of level {level} deleted");
    }
}

/// A store whose second day's `label.tags` chunk of 00:00 the daily job moved to quarantine, once `retained` deleted
/// what the retention tiers delete (the quarantine row and the day's label rollups stay).
fn moved_and_retained(name: &str, retained: impl FnOnce(&Seeded)) -> Seeded {
    let moved = Seeded::build_full(name, &mut Rng::new(5302), &[], Some("label.tags"));
    retained(&moved);
    let quarantine_rows: i64 = open(&moved.db, Access::ReadOnly)
        .expect("open")
        .query_row("SELECT count(*) FROM quarantine", [], |r| r.get(0))
        .expect("count");
    assert!(quarantine_rows > 0, "the quarantine row stays");
    moved
}

/// The per-minute not-read spans of `store` over the second day.
fn day2_per_minute(store: &Seeded) -> (Vec<(i64, i64, perfy_wire::timeline::NotReadCause)>, u32) {
    not_read_of(&timeline_not_read(
        store,
        (DAY2, DAY2 + DAY),
        perfy_wire::timeline::TimelinePer::Minute,
    ))
}

/// Item 592 (BC-3766): once the raw retention has deleted the second day's raw rows, the quarantine row of its moved
/// `label.tags` chunk, the day's label rollups and its numeric rollups staying, the block's ticks are read from the
/// minute rollups of the label series: the per-minute view over the day names the block's minutes with a tick
/// (00:00-02:00, not the hours to the block's end without a tick), "moved to quarantine", as before the deletion.
/// Before (review 531-correctness-2), it gave no span, and the window worded those minutes "Not recorded" again. The
/// per-second view over the night gives no span, as for every moved chunk whose raw rows are deleted: no second of the
/// range is stored, and the moved chunk's span is the stretches of its ticks without a sample (item 581), of which none
/// is read. A moved ticks row still gives its whole block
/// (`a_moved_label_ticks_row_whose_raw_day_was_deleted_keeps_its_block_not_read_whole`).
#[test]
fn a_moved_label_block_whose_raw_day_was_deleted_is_named_from_the_minute_rollups() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let store = moved_and_retained("advice-reads-592-raw", |s| delete_raw_day(s, DAY2));
    assert_eq!(
        (
            day2_per_minute(&store),
            not_read_of(&timeline_not_read(&store, NIGHT, TimelinePer::Second)),
        ),
        (
            (vec![(DAY2, DAY2 + 2 * H, NotReadCause::Quarantined)], 0),
            (Vec::new(), 0)
        )
    );
}

/// Item 592 (BC-3766): once the minute retention has also deleted the second day's minute rollups, the block's ticks
/// are read from the hour rollups: the hours with a tick (00:00 and 01:00), "moved to quarantine".
#[test]
fn a_moved_label_block_whose_minute_rollups_were_deleted_is_named_from_the_hour_rollups() {
    use perfy_wire::timeline::NotReadCause;
    let store = moved_and_retained("advice-reads-592-l1", |s| {
        delete_raw_day(s, DAY2);
        delete_rollup_day(s, DAY2, &[60]);
    });
    assert_eq!(
        day2_per_minute(&store),
        (vec![(DAY2, DAY2 + 2 * H, NotReadCause::Quarantined)], 0)
    );
}

/// Item 592 (BC-3766): with the second day's raw rows and every numeric rollup of the day deleted, nothing tells the
/// block's ticks any more: no span, its minutes read as a gap.
#[test]
fn a_moved_label_block_without_raw_rows_or_rollups_has_no_not_read_span() {
    let store = moved_and_retained("advice-reads-592-none", |s| {
        delete_raw_day(s, DAY2);
        delete_rollup_day(s, DAY2, &[60, 3600]);
    });
    assert_eq!(day2_per_minute(&store), (Vec::new(), 0));
}

/// Review 592-robustness-1 (BC-3766): a label block whose ticks row the daily job moved to quarantine keeps its whole
/// extent unknown once the raw retention has deleted its day (the quarantine row stays with the history): the
/// per-second view over the night names it whole, "moved to quarantine", and the per-minute view over the day names
/// the same minutes as before the deletion (every minute of the block without a second in the label rollups). Its
/// ticks were never known, so the raw rows' deletion does not change it, unlike a moved chunk, whose per-second span
/// is the stretches of ticks no longer stored.
#[test]
fn a_moved_label_ticks_row_whose_raw_day_was_deleted_keeps_its_block_not_read_whole() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let store = Seeded::build_with("advice-reads-592-ticks-row", &mut Rng::new(5316), &[]);
    let row = spoil_label_ticks(&store);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    perfy_store::quarantine::move_row(&conn, &row)
        .expect("move")
        .expect("moved");
    drop(conn);
    let minutes_before = day2_per_minute(&store);
    delete_raw_day(&store, DAY2);
    assert_eq!(
        (
            not_read_of(&timeline_not_read(&store, NIGHT, TimelinePer::Second)),
            day2_per_minute(&store) == minutes_before && !minutes_before.0.is_empty(),
        ),
        (
            (vec![(NIGHT.0, NIGHT.1, NotReadCause::Quarantined)], 0),
            true
        )
    );
}

/// Item 592 (BC-3766): with the second day's raw rows deleted and the minute rollup of one label series of that day
/// spoiled (its last byte, in the checksum, flipped), the ticks that rollup held are unknown: the block is not read
/// whole, from 00:00 to its end, "moved to quarantine".
#[test]
fn a_moved_label_block_with_a_spoiled_minute_rollup_is_not_read_whole() {
    use perfy_wire::timeline::NotReadCause;
    let store = moved_and_retained("advice-reads-592-spoiled", |s| {
        delete_raw_day(s, DAY2);
        let conn = open(&s.db, Access::ReadWrite).expect("open");
        let (id, mut data): (i64, Vec<u8>) = conn
            .query_row(
                "SELECT r.id, r.data FROM rollup r JOIN series s ON s.id = r.series JOIN metric m ON m.id = s.metric \
                 WHERE r.level = 60 AND r.day = ?1 AND m.name = 'label.state'",
                [DAY2 * 1_000_000],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("rollup");
        if let Some(last) = data.last_mut() {
            *last ^= 0xFF;
        }
        conn.execute("UPDATE rollup SET data = ?1 WHERE id = ?2", (data, id))
            .expect("spoil");
    });
    let end = open(&store.db, Access::ReadOnly)
        .expect("open")
        .query_row(
            "SELECT block_end FROM quarantine WHERE origin = 'raw_chunk'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("block end")
        / 1_000_000;
    assert_eq!(
        (end > DAY2 + 2 * H, day2_per_minute(&store)),
        (true, (vec![(DAY2, end, NotReadCause::Quarantined)], 0))
    );
}

/// Item 592 (BC-3767): with the second day's chunk of every label series spoiled in place while its label ticks row
/// decodes, the per-second not-read spans over the night are the stretches the runs of the store intact cover, each
/// "does not decode", as with one chunk spoiled. Before, no series gave a point and only a ticks row that does not
/// decode counted as unread, so the block held no known tick and gave no span: its seconds read as a gap.
#[test]
fn a_label_block_whose_every_chunk_does_not_decode_is_cut_to_its_ticks_row() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let store = Seeded::build_with("advice-reads-592-every-chunk", &mut Rng::new(5310), &[]);
    let intact = timeline_not_read(&store, NIGHT, TimelinePer::Second);
    let metrics: Vec<String> = store
        .view()
        .series()
        .expect("catalogue")
        .into_iter()
        .filter(|e| e.group == LABEL_GROUP.id)
        .map(|e| e.metric)
        .collect();
    let names: Vec<&str> = metrics.iter().map(String::as_str).collect();
    let spoiled = with_spoiled(&store, &names, |s| {
        timeline_not_read(s, NIGHT, TimelinePer::Second)
    });
    let expected: Vec<(i64, i64, NotReadCause)> = covered(&intact.reply)
        .into_iter()
        .map(|(a, b)| (a, b, NotReadCause::Undecodable))
        .collect();
    assert_eq!(
        (names.len() > 1, not_read_of(&spoiled)),
        (true, (expected, 0))
    );
}

/// Item 531 (BC-3577): a block whose label ticks row does not decode, in place or moved to quarantine, has unknown
/// ticks: its span cut to the range goes out whole (the night, "does not decode", then "moved to quarantine").
#[test]
fn a_label_block_whose_ticks_row_is_unread_is_not_read_whole() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let store = Seeded::build_with("advice-reads-531-ticks", &mut Rng::new(5314), &[]);
    let row = spoil_label_ticks(&store);
    let in_place = timeline_not_read(&store, NIGHT, TimelinePer::Second);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    perfy_store::quarantine::move_row(&conn, &row)
        .expect("move")
        .expect("moved");
    drop(conn);
    let moved = timeline_not_read(&store, NIGHT, TimelinePer::Second);
    assert_eq!(
        (not_read_of(&in_place), not_read_of(&moved)),
        (
            (vec![(NIGHT.0, NIGHT.1, NotReadCause::Undecodable)], 0),
            (vec![(NIGHT.0, NIGHT.1, NotReadCause::Quarantined)], 0)
        )
    );
}

/// Review 531-tests-4: per minute over the third day's first 12 h, whose label rollups are computed from raw data
/// (after the daily job's mark), a `label.state` chunk of its 00:00 block spoiled in place gives the block's minutes
/// with a tick (00:00-02:00) as not read, "does not decode", with the note that names the block; a `label.tags` chunk
/// spoiled there gives none, as its seconds keep their state.
#[test]
fn the_per_minute_view_names_a_label_block_that_does_not_decode_in_place() {
    use perfy_wire::timeline::{NotReadCause, TimelinePer};
    let day3 = T0 + 2 * DAY;
    let range = (day3, day3 + 12 * H);
    let store = Seeded::build_with("advice-reads-531-minute-in-place", &mut Rng::new(5315), &[]);
    let at = |metric: &str| {
        let data = spoil_chunk(&store.db, metric, day3);
        let reply = timeline_not_read(&store, range, TimelinePer::Minute);
        store.restore_at(metric, day3, data);
        reply
    };
    let state = at("label.state");
    let tags = at("label.tags");
    let note = "labels from 2026-10-05T00:00:00Z to 2026-10-05T02:00:00Z not read, left out (labels: the block of \
                2026-10-05T00:00:00Z does not decode (";
    assert_eq!(
        (
            not_read_of(&state),
            state.reply.notes.iter().any(|n| n.0.starts_with(note)),
            not_read_of(&tags),
        ),
        (
            (vec![(day3, day3 + 2 * H, NotReadCause::Undecodable)], 0),
            true,
            (Vec::new(), 0),
        ),
        "{:?}",
        state.reply.notes
    );
}

// Item 581, review 581-correctness-1 and 581-tests-2 (BC-3571): a label chunk moved to quarantine whose block a relabel
// wrote again. The relabel writes the block's raw chunks; the label rollups keep leaving the whole block out while the
// quarantine row stays (`label_rollup::quarantined_spans`, `write_day_if_whole`).

/// Writes the second day's `label.tags` chunk of 00:00, moved to quarantine by [`Seeded::build_full`], again in
/// `raw_chunk` with the bytes it held before it was spoiled, as a relabel of the block writes it, and keeps the
/// quarantine row. Returns the quarantine row's id.
fn write_moved_tags_again(store: &Seeded) -> i64 {
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let (id, series, start, mut data): (i64, i64, i64, Vec<u8>) = conn
        .query_row(
            "SELECT id, series, ts, data FROM quarantine WHERE origin = 'raw_chunk'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("quarantine row");
    // `spoil_chunk` flipped the last byte (in the checksum).
    if let Some(last) = data.last_mut() {
        *last ^= 0xFF;
    }
    conn.execute(
        "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
         VALUES (?1, ?2, 1, NULL, NULL, ?3)",
        (series, start, data),
    )
    .expect("chunk written again");
    id
}

/// What the readers of the label rollups give over the second day's night: the cross scan's left-out hours, the
/// per-minute not-read spans (count, seconds), the rollups' seconds of the moved block, and the cross scan's read.
fn rollup_readers(store: &Seeded) -> (usize, (usize, i64), u64, crate::workload_cmd::ScanRead) {
    use perfy_wire::timeline::TimelinePer;
    let view = store.view();
    let entries = view.series().expect("catalogue");
    let rollups = view
        .label_rollups(Level::L1, ts(WINDOW.0), ts(WINDOW.1))
        .expect("rollups");
    let hours =
        crate::workload_cmd::quarantined_label_hours(&view, &entries, &rollups.days, |_| true)
            .expect("left-out hours")
            .len();
    drop(view);
    let minute = not_read_of(&timeline_not_read(store, NIGHT, TimelinePer::Minute)).0;
    (
        hours,
        (minute.len(), minute.iter().map(|(a, b, _)| b - a).sum()),
        rollup_seconds(store, (DAY2, DAY2 + 4 * H)).0,
        scan_parts(store, &StressHours::default()).1,
    )
}

/// Review 581-correctness-1: once the relabel wrote a moved `label.tags` block again, the readers of the label
/// rollups still name it as not read, as the rollups still leave it out: 2 left-out hours, the per-minute span of
/// 00:00-02:00 (7200 s), no rollup second, and the cross scan's read unchanged. Before the review, the moved chunk's
/// ticks read as known there: no left-out hour, no per-minute span, and the two hours dropped out of the cross scan
/// without a note, as time without data.
#[test]
fn a_moved_label_block_written_again_stays_not_read_for_the_rollup_readers() {
    let store = Seeded::build_full(
        "advice-reads-581-rollups",
        &mut Rng::new(5302),
        &[],
        Some("label.tags"),
    );
    let before = rollup_readers(&store);
    write_moved_tags_again(&store);
    let after = rollup_readers(&store);
    assert_eq!(
        (
            (before.0, before.1, before.2),
            before.3.unreadable,
            after.clone()
        ),
        ((2, (1, 7200), 0), 2, before),
    );
}

/// Review 581-tests-2: once the relabel wrote a moved `label.tags` block again, the raw readers read it
/// (`unread_spans` without a read of the caller): `label.tags` has no unknown span over the block, and the GAME seconds
/// are those of the store without the quarantine row, while before the rewrite the block is named and the second
/// day's GAME seconds are left out.
#[test]
fn a_moved_label_block_written_again_is_read_by_the_game_seconds() {
    let store = Seeded::build_full(
        "advice-reads-581-game",
        &mut Rng::new(5302),
        &[],
        Some("label.tags"),
    );
    let read = |store: &Seeded| {
        let view = store.view();
        let entries = view.series().expect("catalogue");
        let tags = entries
            .iter()
            .find(|e| e.metric == "label.tags")
            .expect("label.tags");
        let spans = crate::advice_reads::unread_spans(&view, tags, &[], (ts(DAY2), ts(DAY2 + DAY)))
            .expect("spans")
            .len();
        let game = game_seconds_alone(store, &view, &entries).expect("GAME seconds");
        (spans, game)
    };
    let moved = read(&store);
    let id = write_moved_tags_again(&store);
    let written = read(&store);
    open(&store.db, Access::ReadWrite)
        .expect("open")
        .execute("DELETE FROM quarantine WHERE id = ?1", [id])
        .expect("quarantine row");
    let unmoved = read(&store);
    assert_eq!((moved.0, moved.1 != unmoved.1, written), (1, true, unmoved),);
}
