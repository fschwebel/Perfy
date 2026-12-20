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
//! from the all-core score before), clocks, temperatures and their limit, the GPU memory holders, the parked flags
//! of two logical processors of CCD1, the game list flag, the display and the power source. The daily job runs at
//! the third day's 12:00 (the first two days compacted), and the third day's 12:00-14:30 stays in the open block,
//! with an AI session. The third day has no headroom, so the GAME seconds read its state and workload labels
//! themselves. Two chunks of the second (compacted) day are spoiled: the tags' and a GPU holder's; their seconds
//! read as seconds without them, as before item 504.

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
use perfy_store::labels::SessionRow;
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
/// The series whose chunk of the second (compacted) day is spoiled.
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
    fn build(name: &str, rng: &mut Rng) -> Seeded {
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
                        "bytes1" => 6.0 * GIB + rng.range_i64(0, 2048) as f64 * (1u64 << 20) as f64,
                        "small" => rng.range_i64(0, 64) as f64 * (1u64 << 20) as f64,
                        "pid2" => 3000.0,
                        "bytes2" => rng.range_i64(1, 3) as f64 * GIB,
                        "vram" => 8.0 * GIB + rng.range_i64(0, 1024) as f64 * (1u64 << 20) as f64,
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
        // Each group's first two days are one compacted block each, and the third day's 12:00 block is open.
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
            (4, 0),
            "compacted days and open block"
        );
        // Two spoiled chunks of the second day, the tags' and a GPU holder's: the last byte of each (in its checksum)
        // flipped, so that the chunk always changes (BC-3303).
        for metric in SPOILED {
            let (id, mut data): (i64, Vec<u8>) = conn
                .query_row(
                    "SELECT c.id, c.data FROM raw_chunk c JOIN series s ON s.id = c.series \
                     JOIN metric m ON m.id = s.metric WHERE c.block_start = ?1 AND m.name = ?2",
                    ((T0 + DAY) * 1_000_000, metric),
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .expect("chunk");
            if let Some(last) = data.last_mut() {
                *last ^= 0xFF;
            }
            conn.execute("UPDATE raw_chunk SET data = ?1 WHERE id = ?2", (data, id))
                .expect("spoil");
        }
        drop(w);
        // Each spoiled chunk reads as a block that does not decode.
        let view = StoreView::open(&db).expect("view");
        let entries = view.series().expect("catalogue");
        for metric in SPOILED {
            let e = entries
                .iter()
                .find(|e| e.metric == metric)
                .expect("spoiled series");
            let read = view
                .read_series(e.id, ts(T0 + DAY), ts(T0 + 2 * DAY))
                .expect("read");
            assert_eq!(read.corrupt.len(), 1, "{metric} does not decode");
        }
        let episodes = sessions
            .iter()
            .filter(|s| s.workload == Workload::Game)
            .map(|s| EpisodeSummary {
                resource: ResourceRef::new(ResourceKind::Cpu1T, "CPU"),
                start: s.start,
                end: s.end,
                sustained: true,
                tags: {
                    let mut t = Tags::EMPTY;
                    t.insert(Tag::X3dMisplaced);
                    t
                },
                workload: Some(Workload::Game),
                top: Vec::new(),
            })
            .collect();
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
        Seeded {
            db,
            sessions,
            episodes,
            inventory,
            _dir: dir,
        }
    }

    fn view(&self) -> StoreView {
        StoreView::open(&self.db).expect("view")
    }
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
    let (placement, processes) =
        crate::workload_cmd::ai_placement_read_with(&view, &entries, sessions, b)?;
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
        (Some(&store.inventory), sessions, &processes),
        e,
    )?;
    Ok((
        format!("{game_vram:?}\n{placement:?}\n{processes:?}\n{x3d:?}\n{listed:?}\n{vram:?}"),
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
    crate::workload_cmd::headroom_and_game_seconds(
        view,
        entries,
        (&store.sessions, &game_days()),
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

/// Item 504: the headroom and the GAME seconds read in one pass give what the two reads gave.
#[test]
fn the_one_pass_of_headroom_and_game_seconds_equals_the_two_reads() {
    check("advice-reads-one-pass", 2, |rng, case| {
        let store = Seeded::build(&format!("advice-reads-one-pass-{case}"), rng);
        let view = store.view();
        let entries = view.series().map_err(|e| e.to_string())?;
        let one = one_pass(&store, &view, &entries)?;
        let two = (
            headroom_alone(&view, &entries)?,
            game_seconds_alone(&store, &view, &entries),
        );
        if !one.0.1.is_empty() && format!("{one:?}") == format!("{two:?}") {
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
