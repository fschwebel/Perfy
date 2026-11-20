//! The synthetic desktop of the gallery: a 16-core, 32-thread CPU on two CCDs (the class of the development
//! machine, no identity of it), 64 GiB of memory, a discrete and an integrated GPU, three disks, two network
//! adapters and the process top-N, every series built from the metric catalogue (`perfy_model::metrics`) with
//! `ScenarioBuilder`. Device names are generic placeholders and every serial number is a run of zeros.
//!
//! - [`live_hour`]: one hour at 1 s while a game runs, with the M5.10 vendor-source fixture overlaid
//!   (`perfy::ui::fixture`) from a game started a minute before the hour, and the placeholder game in the foreground.
//! - [`week`]: seven days at one sample per minute with a day and night pattern, night gaps (sleep) and one
//!   service stop, for the 7-day History range; a frame rate only during the evening games, as the collector writes
//!   none without a game.

use perfy_model::frame::GroupId;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId};
use perfy_model::metrics;
use perfy_model::process::{
    Activity, GpuUse, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
};
use perfy_model::time::Timestamp;
use perfy_replay::scenario::{ScenarioBuilder, Signal, scenarios};
use perfy_replay::trace::Trace;
use perfy_wire::ui::{Gap, GapReason, InventoryItem, InventoryKey, InventorySnapshot};
use std::sync::Arc;

/// The end of every synthetic trace: 2026-10-04T12:00:00Z, the "as of" of the advice document.
pub const END_S: i64 = 1_791_115_200;
/// Length of the live trace.
pub const LIVE_S: u32 = 3600;
/// How long before the live hour the game started (`fixture::overlay_running`): past its loading seconds and the
/// fixture's warm-up ramps.
const GAME_LEAD_S: u32 = 60;
/// The 1 s group of the base series.
const FAST: GroupId = GroupId(1);
/// The 1 min group of the week.
const MINUTE: GroupId = GroupId(2);

/// CCDs, cores per CCD and threads per core of the synthetic CPU.
const CCDS: u16 = 2;
const CORES_PER_CCD: u16 = 8;
const THREADS_PER_CORE: u16 = 2;

/// The integrated GPU's placeholder instance id (the discrete one is `scenarios::GPU_ID`).
const IGPU_ID: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_C9\0&0&0&00000000";
/// Disks: (placeholder model, serial run of zeros), with read/write rates in B/s while gaming.
pub const DISKS: [(&str, &str, f64, f64); 3] = [
    ("NVMe SSD 2TB (system)", "0000000000000001", 2.4e6, 0.9e6),
    ("NVMe SSD 4TB (data)", "0000000000000002", 38.0e6, 0.2e6),
    ("SATA HDD 8TB (archive)", "0000000000000003", 0.0, 0.0),
];
/// Network adapters (placeholder GUIDs): wired, then an idle Wi-Fi adapter.
const NETS: [(&str, f64, f64); 2] = [
    (scenarios::NET_ID, 410_000.0, 62_000.0),
    ("{00000000-0000-0000-0000-000000000002}", 900.0, 300.0),
];

fn entity(r: Result<EntityKey, perfy_model::identity::InvalidKey>) -> EntityKey {
    r.unwrap_or_else(|e| panic!("synthetic entity key: {e:?}"))
}

/// The catalogue description of `metric` on `entity`, from the first catalogue row of the metric (its source).
fn desc(metric: &str, entity: &EntityKey) -> SeriesDesc {
    let source = metrics::rows(metric)
        .next()
        .unwrap_or_else(|| panic!("{metric} is not a catalogue metric"))
        .source;
    desc_from(metric, entity, source)
}

fn desc_from(metric: &str, entity: &EntityKey, source: &str) -> SeriesDesc {
    metrics::desc(metric, entity.clone(), source)
        .unwrap_or_else(|e| panic!("{metric} on {} from {source}: {e:?}", entity.as_str()))
}

/// How a series moves: a game load held for the hour, or a working day (idle night, work, an evening game).
#[derive(Clone, Copy, PartialEq)]
enum Pattern {
    Live,
    Day,
}

/// A level with its idle value: the signal of `pattern` with a relative jitter, clamped to `[lo, hi]`.
fn signal(pattern: Pattern, idle: f64, busy: f64, jitter: f64, lo: f64, hi: f64) -> Signal {
    let s = match pattern {
        Pattern::Live => Signal::constant(busy),
        // Hours of the day (the trace starts at midnight UTC): idle, work from 08:00, game from 19:00 to 23:00.
        Pattern::Day => Signal::steps(&[
            (0.0, idle),
            (8.0 * 3600.0, idle + (busy - idle) * 0.55),
            (12.5 * 3600.0, idle + (busy - idle) * 0.3),
            (13.5 * 3600.0, idle + (busy - idle) * 0.6),
            (19.0 * 3600.0, busy),
            (23.0 * 3600.0, idle),
        ]),
    };
    s.jitter(jitter).clamp(lo, hi)
}

/// Memory: as [`signal`], but over the live hour the use is lighter until the game loads at 11:10 and then at the
/// game's level, so that the README's Measurements image ("Is memory running out?", #205) shows it rise; the
/// values at the end of the hour, those of Now, are unchanged.
fn memory_signal(pattern: Pattern, idle: f64, busy: f64, jitter: f64, lo: f64, hi: f64) -> Signal {
    match pattern {
        Pattern::Live => Signal::steps(&[(0.0, idle + (busy - idle) * 0.45), (600.0, busy)])
            .jitter(jitter)
            .clamp(lo, hi),
        Pattern::Day => signal(pattern, idle, busy, jitter, lo, hi),
    }
}

/// Adds the base (non-vendor) series of the desktop to `b` in `group`. With `vendor`, also the vendor series the
/// History defaults chart (Tctl, CCD and GPU temperatures, frame rate), for the week (the live hour gets them from
/// the M5.10 fixture instead).
fn desktop(b: &mut ScenarioBuilder, group: GroupId, pattern: Pattern, vendor: bool) {
    let mut add = |d: SeriesDesc, s: Signal| {
        b.series(group, d, s)
            .unwrap_or_else(|e| panic!("synthetic series: {e:?}"));
    };
    let ratio = |idle: f64, busy: f64, j: f64| signal(pattern, idle, busy, j, 0.0, 1.0);
    let pkg = EntityKey::cpu_package(0);
    // Per logical processor: the game's main and render threads on CCD 0 run high, the rest light.
    let mut lp_total = 0.0;
    let mut lp_count = 0.0;
    let mut ccd_load = [0.0f64; CCDS as usize];
    for ccd in 0..CCDS {
        for core in 0..CORES_PER_CCD {
            for t in 0..THREADS_PER_CORE {
                let n = f64::from(core * THREADS_PER_CORE + t);
                let busy = if ccd == 0 {
                    match core {
                        0 => 0.88 - 0.4 * f64::from(t),
                        1 | 2 => 0.62 - 0.25 * f64::from(t),
                        _ => 0.34 - 0.012 * n,
                    }
                } else {
                    0.09 + 0.004 * n
                };
                lp_total += busy;
                lp_count += 1.0;
                ccd_load[usize::from(ccd)] += busy / f64::from(CORES_PER_CCD * THREADS_PER_CORE);
                // Core and thread numbers run across the CCDs, as the CPU provider writes them.
                let global = ccd * CORES_PER_CCD + core;
                let lp = EntityKey::cpu_logical(0, ccd, global, global * THREADS_PER_CORE + t);
                add(desc("cpu.busy", &lp), ratio(0.02, busy, 0.06));
            }
        }
    }
    add(
        desc("cpu.busy", &pkg),
        ratio(0.03, lp_total / lp_count, 0.03),
    );
    for ccd in 0..CCDS {
        add(
            desc("cpu.busy", &EntityKey::cpu_ccd(0, ccd)),
            ratio(0.03, ccd_load[usize::from(ccd)], 0.03),
        );
    }
    add(
        desc("cpu.utility", &pkg),
        signal(pattern, 0.04, 0.41, 0.03, 0.0, 2.0),
    );
    add(
        desc("cpu.freq.actual", &pkg),
        signal(pattern, 3.2e9, 5.35e9, 4e7, 0.4e9, 6e9),
    );
    add(
        desc("cpu.power.package", &pkg),
        signal(pattern, 38.0, 104.0, 3.0, 0.0, 300.0),
    );
    add(
        desc("cpu.power.cores", &pkg),
        signal(pattern, 9.0, 71.0, 3.0, 0.0, 300.0),
    );
    for ccd in 0..CCDS {
        for core in 0..CORES_PER_CCD {
            let c = EntityKey::cpu_core(0, ccd, ccd * CORES_PER_CCD + core);
            let busy = if ccd == 0 {
                5.55e9 - 2e7 * f64::from(core)
            } else {
                5.1e9
            };
            add(
                desc("cpu.freq.effective", &c),
                signal(pattern, 0.4e9, busy, 6e7, 0.0, 6e9),
            );
            let watts = if ccd == 0 {
                7.8 - 0.5 * f64::from(core)
            } else {
                1.6
            };
            add(
                desc("cpu.power.core", &c),
                signal(pattern, 0.3, watts, 0.4, 0.0, 40.0),
            );
        }
    }
    // Memory: 64 GiB.
    let mem = EntityKey::memory();
    let gib = 1_073_741_824.0;
    add(
        desc("mem.used", &mem),
        memory_signal(pattern, 14.2 * gib, 27.6 * gib, 0.05 * gib, 0.0, 64.0 * gib),
    );
    add(
        desc("mem.available", &mem),
        memory_signal(pattern, 49.3 * gib, 35.9 * gib, 0.05 * gib, 0.0, 64.0 * gib),
    );
    add(
        desc("mem.commit", &mem),
        memory_signal(pattern, 22.0 * gib, 41.5 * gib, 0.1 * gib, 0.0, 128.0 * gib),
    );
    add(desc("mem.commit.limit", &mem), Signal::constant(73.5 * gib));
    add(
        desc("proc.count", &EntityKey::system()),
        signal(pattern, 288.0, 341.0, 2.0, 0.0, 2000.0).clamp(0.0, 2000.0),
    );
    // GPUs from PDH and D3DKMT.
    let dgpu = entity(EntityKey::gpu(scenarios::GPU_ID));
    let igpu = entity(EntityKey::gpu(IGPU_ID));
    add(desc("gpu.util.3d", &dgpu), ratio(0.01, 0.71, 0.04));
    add(desc("gpu.util.compute", &dgpu), ratio(0.0, 0.02, 0.01));
    add(desc("gpu.util.video_codec", &dgpu), ratio(0.0, 0.0, 0.0));
    add(
        desc("gpu.vram.dedicated", &dgpu),
        signal(pattern, 1.6 * gib, 11.6 * gib, 0.02 * gib, 0.0, 16.0 * gib),
    );
    add(
        desc("gpu.vram.shared", &dgpu),
        signal(pattern, 0.2 * gib, 0.6 * gib, 0.01 * gib, 0.0, 32.0 * gib),
    );
    add(
        desc_from("gpu.temp", &dgpu, "d3dkmt"),
        signal(pattern, 38.0, 63.0, 0.4, 0.0, 120.0),
    );
    add(desc("gpu.util.3d", &igpu), ratio(0.0, 0.03, 0.01));
    add(
        desc("gpu.vram.shared", &igpu),
        signal(pattern, 0.4 * gib, 0.5 * gib, 0.01 * gib, 0.0, 32.0 * gib),
    );
    // Disks.
    for (model, serial, read, write) in DISKS {
        let d = entity(EntityKey::disk(model, serial));
        let busy = ((read + write) / 120e6).min(0.9);
        add(desc("disk.busy", &d), ratio(0.0, busy, busy * 0.5));
        add(
            desc("disk.read.bytes", &d),
            signal(pattern, read * 0.05, read, read * 0.6, 0.0, 8e9),
        );
        add(
            desc("disk.write.bytes", &d),
            signal(pattern, write * 0.3, write, write * 0.6, 0.0, 8e9),
        );
        let hdd = model.starts_with("SATA HDD");
        add(
            desc("disk.read.latency", &d),
            signal(
                pattern,
                0.0,
                if hdd { 0.0 } else { 0.00011 },
                0.00003,
                0.0,
                1.0,
            ),
        );
        add(
            desc("disk.write.latency", &d),
            signal(
                pattern,
                0.0,
                if hdd { 0.0 } else { 0.00004 },
                0.00001,
                0.0,
                1.0,
            ),
        );
        // The SATA drive's temperature comes from the `ata` source (SMART), the NVMe ones from `nvme`.
        let temp = if hdd {
            desc_from("disk.temp", &d, "ata")
        } else {
            desc("disk.temp", &d)
        };
        add(
            temp,
            signal(
                pattern,
                if hdd { 33.0 } else { 38.0 },
                if hdd { 34.0 } else { 47.0 },
                0.3,
                0.0,
                100.0,
            ),
        );
    }
    // Network adapters.
    for (i, (guid, rx, tx)) in NETS.into_iter().enumerate() {
        let n = entity(EntityKey::net(guid));
        if i == 1 {
            // The Wi-Fi adapter reports its signal strength (the `wlan` source).
            add(
                desc("net.wifi.rssi", &n),
                signal(pattern, -58.0, -54.0, 0.5, -150.0, 30.0),
            );
        }
        add(
            desc("net.rx", &n),
            signal(pattern, rx * 0.04, rx, rx * 0.5, 0.0, 1.25e9),
        );
        add(
            desc("net.tx", &n),
            signal(pattern, tx * 0.1, tx, tx * 0.5, 0.0, 1.25e9),
        );
    }
    if vendor {
        add(
            desc_from("cpu.tctl", &pkg, "rmsdk"),
            signal(pattern, 44.0, 74.0, 0.8, 0.0, 110.0),
        );
        for (ccd, busy) in [(0u16, 66.0), (1, 57.0)] {
            add(
                desc_from("cpu.temp.ccd", &EntityKey::cpu_ccd(0, ccd), "pawnio"),
                signal(pattern, 41.0, busy, 0.8, 0.0, 110.0),
            );
        }
        add(
            desc_from("gpu.temp", &dgpu, "adlx"),
            signal(pattern, 38.0, 63.0, 0.4, 0.0, 120.0),
        );
        add(
            desc_from("gpu.temp.hotspot", &dgpu, "adlx"),
            signal(pattern, 45.0, 81.0, 0.8, 0.0, 120.0),
        );
        add(
            desc_from("gpu.temp.memory", &dgpu, "adlx"),
            signal(pattern, 44.0, 74.0, 0.4, 0.0, 120.0),
        );
        add(
            desc_from("frame.fps", &EntityKey::system(), "presentmon"),
            match pattern {
                Pattern::Live => Signal::constant(60.0).jitter(0.2),
                Pattern::Day => {
                    Signal::steps(&[(0.0, 0.0), (19.0 * 3600.0, 60.0), (23.0 * 3600.0, 0.0)])
                        .jitter(0.3)
                        .clamp(0.0, 1000.0)
                }
            },
        );
    }
}

/// A process row with placeholder identity.
fn process(
    pid: u64,
    image: &str,
    cpu_percent: f64,
    private_mib: u64,
    io: u64,
    threads: u32,
) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: 134_000_000_000_000_000 + i64::try_from(pid).unwrap_or(0),
        parent_pid: 4,
        image: Arc::from(image),
        // 100 ns units over a 1 s interval: 1 thread = 10_000_000.
        cpu_time: Some((cpu_percent * 100_000.0) as i64),
        working_set: private_mib * 1_048_576 * 9 / 10,
        private_bytes: private_mib * 1_048_576,
        io_read_bytes: Some(io * 3 / 4),
        io_write_bytes: Some(io / 4),
        threads,
        max_thread_busy: Some((cpu_percent / 100.0).min(1.0)),
        busiest_thread_id: Some(pid * 4 + 8),
        saturated_threads: 0,
        session: Some(1),
        gpu: None,
        in_run: false,
        run_render: false,
    }
}

/// The process top-N of one tick (the game row is added by `fixture::with_foreground`).
fn processes(tick: Timestamp) -> ProcessSection {
    let mut rows = vec![
        process(5120, "dwm.exe", 3.4, 210, 0, 24),
        process(6012, "explorer.exe", 0.6, 180, 4_000, 96),
        process(7344, "Discord.exe", 1.9, 420, 20_000, 61),
        process(7810, "msedge.exe", 2.7, 690, 140_000, 52),
        process(8204, "steamwebhelper.exe", 1.1, 380, 9_000, 33),
        process(2930, "perfy-collector.exe", 0.4, 46, 61_000, 12),
        process(9032, "obs64.exe", 8.6, 960, 2_400_000, 71),
        process(1448, "svchost.exe", 0.3, 38, 1_000, 18),
        process(11220, "OneDrive.exe", 0.2, 120, 0, 40),
        process(12006, "", 1.0, 0, 0, 32),
    ];
    if let Some(r) = rows.iter_mut().find(|r| r.image.as_ref() == "obs64.exe") {
        r.gpu = Some(GpuUse {
            util_3d: 0.04,
            util_compute: 0.0,
            util_video_codec: 0.18,
        });
    }
    ProcessSection {
        group: FAST,
        tick,
        activity: Activity::Active,
        data: ProcessTick {
            rows,
            other: OtherBucket {
                processes: 318,
                cpu_time: 2_100_000,
                private_bytes: 6_400 * 1_048_576,
                io_bytes: 310_000,
            },
            foreground: None,
        },
    }
}

/// One hour at 1 s while the placeholder game runs, with the vendor-source fixture overlaid from a game started
/// [`GAME_LEAD_S`] seconds before the hour.
pub fn live_hour() -> Trace {
    live_hour_with(false)
}

/// [`live_hour`] with the collector's own cost and a relabel after a classifier upgrade paused by the game
/// (RELABEL-PROGRESS, DEC-170): 62 % of the stored data done, about 40 min of running time left.
pub fn live_hour_relabel() -> Trace {
    live_hour_with(true)
}

fn live_hour_with(relabel: bool) -> Trace {
    let start = Timestamp::from_secs(END_S - i64::from(LIVE_S));
    let mut b = ScenarioBuilder::new(
        "ui_gallery_desktop",
        "impractical: a review gallery needs every source and a game at once, without this machine's data",
        start,
        LIVE_S,
    )
    .unwrap_or_else(|e| panic!("builder: {e:?}"));
    b.group(FAST, 1_000_000)
        .unwrap_or_else(|e| panic!("group: {e:?}"));
    desktop(&mut b, FAST, Pattern::Live, false);
    if relabel {
        let sys = EntityKey::system();
        for (metric, value) in [
            ("self.cpu.time", 0.0121),
            ("self.mem.private", 31.0 * 1024.0 * 1024.0),
            ("self.relabel.busy", 0.0021),
            ("self.relabel.done", 1_607_040.0),
            ("self.relabel.pending", 984_960.0),
            ("self.relabel.pause", 1.0),
            ("self.relabel.time_left", 2_400.0),
        ] {
            b.series(
                FAST,
                desc_from(metric, &sys, "collector"),
                Signal::constant(value),
            )
            .unwrap_or_else(|e| panic!("synthetic series: {e:?}"));
        }
    }
    let mut base = b.build().unwrap_or_else(|e| panic!("build: {e:?}"));
    // Process rows every 5 s (the UI shows the latest).
    base.processes = base
        .frames
        .iter()
        .filter(|f| f.group == FAST && f.tick.micros().rem_euclid(5_000_000) == 0)
        .map(|f| processes(f.tick))
        .collect();
    // The game loaded a minute before the hour: its loading seconds (0 fps) and warm-up ramps are not in the images
    // (item 296).
    let merged = perfy::ui::fixture::overlay_running(base, GAME_LEAD_S)
        .unwrap_or_else(|e| panic!("overlay: {e:?}"));
    perfy::ui::fixture::with_foreground(merged, Timestamp::from_micros(0))
}

/// Whether `t` falls in the week's evening game, 19:00 to 23:00 UTC ([`Pattern::Day`]).
pub fn in_evening_game(t: Timestamp) -> bool {
    let hour = t.micros().div_euclid(1_000_000).rem_euclid(86_400) / 3600;
    (19..23).contains(&hour)
}

/// Seven days at one sample per minute ending at [`END_S`], with gaps (as a store has them) and their causes; the
/// frame rate only during the evening games.
pub fn week() -> (Trace, Vec<Gap>) {
    const NAMES: [&str; 8] = [
        "ui_gallery_week_0",
        "ui_gallery_week_1",
        "ui_gallery_week_2",
        "ui_gallery_week_3",
        "ui_gallery_week_4",
        "ui_gallery_week_5",
        "ui_gallery_week_6",
        "ui_gallery_week_7",
    ];
    let day = 86_400i64;
    // Eight days from midnight UTC, cut to the seven days before END_S (noon).
    let first_midnight = (END_S - 7 * day).div_euclid(day) * day + day;
    let mut trace: Option<Trace> = None;
    for (i, name) in NAMES.iter().enumerate() {
        let start = first_midnight + i64::try_from(i).unwrap_or(0) * day - day;
        let mut b = ScenarioBuilder::new(
            name,
            "impractical: a seven-day history of every source without this machine's data",
            Timestamp::from_secs(start),
            86_400,
        )
        .unwrap_or_else(|e| panic!("builder: {e:?}"));
        b.group(MINUTE, 60_000_000)
            .unwrap_or_else(|e| panic!("group: {e:?}"));
        desktop(&mut b, MINUTE, Pattern::Day, true);
        let t = b.build().unwrap_or_else(|e| panic!("build: {e:?}"));
        match &mut trace {
            None => trace = Some(t),
            Some(all) => all.frames.extend(t.frames),
        }
    }
    let mut trace = trace.unwrap_or_else(|| panic!("no day built"));
    let from = END_S - 7 * day;
    // Sleep from 01:30 to 07:00 every night, one service stop of 40 min on the third day.
    let mut gaps = Vec::new();
    let mut d = first_midnight - day;
    while d < END_S {
        gaps.push((d + 5400, d + 25_200, GapReason::Suspend));
        d += day;
    }
    let stop = first_midnight + 2 * day + 15 * 3600;
    gaps.push((stop, stop + 2400, GapReason::ServiceStopped));
    trace.frames.retain(|f| {
        let s = f.tick.micros().div_euclid(1_000_000);
        s >= from && s < END_S && !gaps.iter().any(|(a, b, _)| s >= *a && s < *b)
    });
    // A frame rate only while the evening game runs: without a target the collector writes no frame data, never
    // 0 fps (`perfy_collect::frametiming::provider`; item 296, BC-139).
    let fps: Vec<SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.metric.as_str() == "frame.fps")
        .map(|s| s.id)
        .collect();
    for f in &mut trace.frames {
        if !in_evening_game(f.tick) {
            f.samples.retain(|(id, _)| !fps.contains(id));
        }
    }
    let gaps = gaps
        .into_iter()
        .filter(|(a, _, _)| *a >= from && *a < END_S)
        .map(|(a, b, reason)| Gap {
            from: Timestamp::from_secs(a),
            to: Timestamp::from_secs(b),
            reason,
        })
        .collect();
    (trace, gaps)
}

/// The inventory facts of each GPU of the gallery, by instance id, in the collector's formats
/// (`perfy_collect::inventory::{gpu_items, gpu_class_items, gpu_name_item}`).
fn gpu_facts(instance: &str) -> [(&'static str, &'static str); 8] {
    if instance == IGPU_ID {
        [
            ("name", "Integrated GPU"),
            ("device", "1002:13C0"),
            ("vram", "512 MiB"),
            ("bar_max", "256 MiB"),
            ("resizable_bar", "off"),
            ("kind", "integrated"),
            ("dedicated_bytes", "536870912"),
            ("hags", "on"),
        ]
    } else {
        [
            ("name", "Discrete GPU 16 GB"),
            ("device", "1002:7550"),
            ("vram", "16 GiB"),
            // The BAR the advice fixture's D3 item cites (tests/common/docs.rs: `gpu.1.bar_max`).
            ("bar_max", "16 GiB"),
            ("resizable_bar", "on"),
            ("kind", "discrete"),
            ("dedicated_bytes", "17179869184"),
            ("hags", "on"),
        ]
    }
}

/// A generic inventory snapshot (placeholders; no serial numbers) with the keys and value formats the collector
/// writes (`perfy_collect::inventory`, sensors.md "Inventory"; BC-139): instances are numbered as the collector
/// numbers them, GPUs in the order of their entity keys and network interfaces with the entity key of their
/// series.
pub fn inventory() -> InventorySnapshot {
    let fixed = [
        // The BIOS the advice fixture's D1 item cites (tests/common/docs.rs), so both pages agree (UIF-63).
        ("bios.date", "2025-02-14"),
        ("bios.vendor", "Board vendor"),
        ("bios.version", "1.A50"),
        ("board.manufacturer", "Board vendor"),
        ("board.product", "X870E desktop board"),
        ("cpu.name", "16-core desktop CPU"),
        ("cpu.microcode", "0x0B404027"),
        ("memory.slots", "4"),
        ("memory.count", "2"),
        ("memory.slot.0.locator", "DIMMA1"),
        ("memory.slot.0.bank", "P0 CHANNEL A"),
        ("memory.slot.0.populated", "no"),
        ("memory.slot.1.locator", "DIMMA2"),
        ("memory.slot.1.bank", "P0 CHANNEL A"),
        ("memory.slot.1.populated", "yes"),
        ("memory.slot.2.locator", "DIMMB1"),
        ("memory.slot.2.bank", "P0 CHANNEL B"),
        ("memory.slot.2.populated", "no"),
        ("memory.slot.3.locator", "DIMMB2"),
        ("memory.slot.3.bank", "P0 CHANNEL B"),
        ("memory.slot.3.populated", "yes"),
        ("memory.0.locator", "DIMMA2"),
        ("memory.0.bank", "P0 CHANNEL A"),
        ("memory.0.type", "DDR5"),
        ("memory.0.size", "32 GiB"),
        ("memory.0.speed", "6000 MT/s"),
        // The configured speed the advice fixture's change event ends on (tests/common/docs.rs).
        ("memory.0.configured_speed", "6000 MT/s"),
        ("memory.0.configured_voltage", "1350 mV"),
        ("memory.0.manufacturer", "Module maker"),
        ("memory.0.part_number", "DDR5-6000 32 GB module"),
        ("memory.1.locator", "DIMMB2"),
        ("memory.1.bank", "P0 CHANNEL B"),
        ("memory.1.type", "DDR5"),
        ("memory.1.size", "32 GiB"),
        ("memory.1.speed", "6000 MT/s"),
        ("memory.1.configured_speed", "6000 MT/s"),
        ("memory.1.configured_voltage", "1350 mV"),
        ("memory.1.manufacturer", "Module maker"),
        ("memory.1.part_number", "DDR5-6000 32 GB module"),
        ("display.count", "1"),
        ("display.0.monitor", "XYZ 0001"),
        ("display.0.edid", "1.4"),
        ("display.0.name", "Desktop monitor"),
        // The 60 Hz display without VRR of the advice fixture's display item (tests/common/docs.rs).
        ("display.0.mode", "3840x2160 60.00 Hz"),
        ("display.0.refresh_rates", "30.00, 60.00 Hz"),
        ("display.0.vertical_range", "24-60 Hz"),
        ("display.0.vrr", "not advertised"),
        ("power.plan", "Balanced"),
        ("power.plan_guid", "381b4222-f694-41f0-9685-ff5bb260df2e"),
        ("vbs.state", "running"),
        ("hvci.state", "running"),
    ];
    let mut items: Vec<(String, String)> = fixed
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    // The CPU facts the collector writes (cpu-support.md section 5.2): a desktop AMD part with two CCDs, the first
    // with V-Cache. Generic: the family and model identify a generation, not a product name.
    for (k, v) in [
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.family", "0x1A"),
        ("cpu.model", "0x44"),
        ("cpu.stepping", "0x0"),
        ("cpu.hybrid", "no"),
        ("cpu.smt", "yes"),
    ] {
        items.push((k.to_owned(), v.to_owned()));
    }
    // Per CCD: 1 MiB of L2 per core; 96 MiB of L3 on the V-Cache CCD 0, 32 MiB on CCD 1.
    for (ccd, l3_mib) in [(0u16, 96u64), (1, 32)] {
        let group = format!("cpu.pkg0.ccd{ccd}");
        items.push((format!("{group}.kind"), "ccd".to_owned()));
        items.push((format!("{group}.cores"), CORES_PER_CCD.to_string()));
        items.push((
            format!("{group}.lps"),
            (CORES_PER_CCD * THREADS_PER_CORE).to_string(),
        ));
        items.push((format!("{group}.efficiency_class"), "0".to_owned()));
        items.push((format!("{group}.l2_bytes"), (1024u64 * 1024).to_string()));
        items.push((
            format!("{group}.l3_bytes"),
            (l3_mib * 1024 * 1024).to_string(),
        ));
    }
    let mut gpus = [scenarios::GPU_ID, IGPU_ID].map(|id| (entity(EntityKey::gpu(id)), id));
    gpus.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    items.push(("gpu.count".to_owned(), gpus.len().to_string()));
    for (i, (_, id)) in gpus.iter().enumerate() {
        for (field, value) in gpu_facts(id) {
            items.push((format!("gpu.{i}.{field}"), value.to_owned()));
        }
    }
    items.push(("disk.count".to_owned(), DISKS.len().to_string()));
    for (i, (model, ..)) in DISKS.iter().enumerate() {
        let class = if model.contains("HDD") { "hdd" } else { "nvme" };
        items.push((format!("disk.{i}.model"), (*model).to_owned()));
        items.push((format!("disk.{i}.class"), class.to_owned()));
    }
    items.push(("net.count".to_owned(), NETS.len().to_string()));
    for (i, ((guid, ..), alias)) in NETS.iter().zip(["Ethernet", "Wi-Fi"]).enumerate() {
        let key = entity(EntityKey::net(guid));
        items.push((format!("net.{i}.entity"), key.as_str().to_owned()));
        items.push((format!("net.{i}.alias"), alias.to_owned()));
    }
    InventorySnapshot {
        taken_at: Timestamp::from_secs(END_S - 3600),
        items: items
            .into_iter()
            .map(|(k, value)| InventoryItem {
                key: InventoryKey::new(&k).unwrap_or_else(|e| panic!("inventory key {k}: {e:?}")),
                value,
            })
            .collect(),
    }
}
