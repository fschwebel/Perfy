//! Item 530 (POINTS-READERS, BC-977): the readers of a raw series that kept only `RawRead::points` read the seconds of a
//! stored block that does not decode as seconds without the series. Each reader below gets a seeded store with the
//! chunk of one series spoiled (its last byte flipped, so that its block does not decode), one at a time, against the
//! same store intact, and treats those seconds as not read: it leaves out what they would decide, names them, and
//! never draws from them the absence of what they would show.
//!
//! The store: from 2026-10-03 00:00 UTC to the third day's 08:00, one tick every 30 s in the analysed group and in the
//! label group: memory with commit at 95 % of its limit from 20:00 to 22:00 on the first two days and from 04:00 to
//! 06:00 on the third (D4 advises a page file size on the store intact), the SoC voltage above 1.30 V at noon of the
//! first day, a SATA disk whose link error count rose twice on the second day, an NVMe drive reporting a critical
//! warning in the newest block, the power settings, a Wi-Fi interface and a wired one (the wired one carrying the most
//! traffic in the newest block, at 1 Gbit/s there and 100 Mbit/s before), the integrated GPU busy on the second morning
//! (and an idle second series of its 3D engine), Intel's power limits (PL1 raised to 4095.875 W, no effective limit,
//! in the newest block), the discrete GPU's memory, an NVMe thermal episode on the second afternoon, temperatures and
//! power, and the collector's self-cost; AI sessions on the second morning and the third morning; an inventory with
//! both GPUs and both interfaces, of an AM5 desktop ([`Profile`]: an Intel desktop for D14, an Intel hybrid laptop on
//! the Power saver plan, on battery on the first day and on AC power after, for D13). The daily job ran at the end:
//! the first two days are one compacted block each, the third day's blocks of 00:00 and 04:00 are sealed.

use crate::advice_cmd::{Evaluation, evaluate};
use perfy_analyze::advice::workload_rules::{EpisodeSummary, Media, ResourceRef};
use perfy_analyze::advice::{Check, Item, RuleId, State};
use perfy_analyze::label::{State as LabelState, Tag, Tags};
use perfy_analyze::workload::Workload;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId, SeriesKind};
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::metrics;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::db::{Access, open};
use perfy_store::jobs::JobPolicy;
use perfy_store::labels::SessionRow;
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::PathBuf;

const DAY: i64 = 86_400;
const H: i64 = 3_600;
const GIB: f64 = (1u64 << 30) as f64;
const MIB: f64 = (1u64 << 20) as f64;
/// 2026-10-03 00:00 UTC.
const T0: i64 = 1_790_985_600;
/// The end of the data and the evaluation time: the third day's 08:00.
const END: i64 = T0 + 2 * DAY + 8 * H;
/// One tick every 30 s: the integrated GPU has an hour of active seconds read (D12 needs one) with a day left out.
const STEP: i64 = 30;
/// The second day, one compacted block.
const DAY1: i64 = T0 + DAY;
/// The newest sealed block: the third day's 04:00 to 08:00.
const LAST: i64 = T0 + 2 * DAY + 4 * H;
const FAST: GroupId = GroupId(1);
const HDD: (&str, &str) = ("HDD MODEL 4TB", "SERIAL-ONE");
const NVME: (&str, &str) = ("NVME MODEL 2TB", "SERIAL-TWO");
const IGPU: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_1&REV_C1\4&2&0&0";
/// The same integrated GPU under a second instance (a second `gpu.util.3d` series of the device, always idle): D12
/// takes a second's value from the first series that has it.
const IGPU_AGAIN: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_1&REV_C1\4&2&0&8";
const DGPU: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_1&REV_C0\4&1&0&0";
const WIFI: &str = "{11111111-2222-3333-4444-555555555555}";
const WIRED: &str = "{66666666-7777-8888-9999-aaaaaaaaaaaa}";

fn ts(s: i64) -> Timestamp {
    Timestamp::from_secs(s)
}

/// What a series holds at a tick.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Total,
    Limit,
    Commit,
    Available,
    Pagefile,
    Soc,
    Crc,
    Zero,
    Warning,
    Spare,
    Wear,
    Saver,
    Mode,
    Ac,
    WifiRx,
    WiredRx,
    Rssi,
    Link,
    Util3d,
    Idle,
    Pl1,
    Pl2,
    Tau,
    Mask,
    Vram,
    DiskTemp,
    Throttle,
    Tctl,
    GpuTemp,
    Power,
    SelfCpu,
    SelfWs,
    SelfPrivate,
    Handles,
    Threads,
    State,
    Workload,
}

/// The machine a store describes ([`Store::build_as`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Profile {
    /// A desktop with an AM5 processor, its integrated GPU and a graphics card.
    Amd,
    /// A desktop with an Intel Core i9-13900K (D14 applies).
    Intel,
    /// A laptop with an Intel hybrid processor on the Power saver plan with Game Mode on (D13 applies), on battery on
    /// the first day and on AC power after.
    Laptop,
}

/// The value of `kind` at the tick `t` (s) on a store of `profile`.
fn value(profile: Profile, kind: Kind, t: i64) -> f64 {
    let day = (t - T0).div_euclid(DAY);
    let hour = (t - T0).rem_euclid(DAY) / H;
    let newest = day == 2 && hour >= 4;
    let ai = (day == 1 && (10..12).contains(&hour)) || (day == 2 && hour == 5);
    match kind {
        Kind::Total => 32.0 * GIB,
        Kind::Limit => 40.0 * GIB,
        Kind::Commit if day < 2 && (20..22).contains(&hour) => 38.0 * GIB,
        Kind::Commit if day == 2 && (4..6).contains(&hour) => 38.0 * GIB,
        Kind::Commit => 16.0 * GIB,
        Kind::Available if day == 1 && hour == 20 => 2.0 * GIB,
        Kind::Available => 20.0 * GIB,
        Kind::Pagefile => 0.1,
        Kind::Soc if day == 0 && hour == 12 => 1.35,
        Kind::Soc => 1.10,
        Kind::Crc => match (day, hour) {
            (0, _) => 5.0,
            (1, h) if h < 12 => 5.0,
            (1, h) if h < 18 => 6.0,
            _ => 7.0,
        },
        Kind::Zero | Kind::Saver | Kind::Mask | Kind::Idle => 0.0,
        // Bit 2: the drive's reliability is degraded, in the newest block only.
        Kind::Warning if newest => 4.0,
        Kind::Warning => 0.0,
        Kind::Spare => 1.0,
        Kind::Wear => 0.05,
        // Best performance on the third day's first block, then a game hides the mode (5, Game Mode).
        Kind::Mode if day == 2 && hour < 4 => 3.0,
        Kind::Mode if newest => 5.0,
        Kind::Mode => 2.0,
        // The laptop on battery on the first day (0), on AC power after (1).
        Kind::Ac if profile == Profile::Laptop && day == 0 => 0.0,
        Kind::Ac => 1.0,
        Kind::WifiRx => 1e5,
        Kind::WiredRx if newest => 1e6,
        Kind::WiredRx => 0.0,
        Kind::Rssi => -50.0,
        // 1 Gbit/s in the newest block, 100 Mbit/s before (stored in B/s).
        Kind::Link if newest => 125e6,
        Kind::Link => 12.5e6,
        Kind::Util3d if day == 1 && (8..10).contains(&hour) => 0.5,
        Kind::Util3d => 0.001,
        // The field's maximum, no effective limit (D14 advises on an Intel desktop), in the newest block only.
        Kind::Pl1 if newest => 4095.875,
        Kind::Pl1 => 125.0,
        Kind::Pl2 => 253.0,
        Kind::Tau => 56.0,
        Kind::Vram if ai && day == 1 => 12.0 * GIB,
        Kind::Vram if ai => 10.0 * GIB,
        Kind::Vram => 2.0 * GIB,
        Kind::DiskTemp if day == 1 && hour == 14 => 70.0,
        Kind::DiskTemp => 45.0,
        Kind::Throttle if day == 1 && hour == 14 => 1.0,
        Kind::Throttle => 0.0,
        Kind::Tctl => 60.0,
        Kind::GpuTemp => 55.0,
        Kind::Power => 80.0,
        Kind::SelfCpu => 0.004,
        Kind::SelfWs => 48.0 * MIB,
        Kind::SelfPrivate if newest => 40.0 * MIB,
        Kind::SelfPrivate => 31.0 * MIB,
        Kind::Handles => 310.0,
        Kind::Threads => 24.0,
        Kind::State => f64::from(LabelState::Limited.code()),
        Kind::Workload if ai => f64::from(Workload::Ai.code()),
        Kind::Workload => f64::from(Workload::Other.code()),
    }
}

/// The AI sessions: the second day's 10:00 to 12:00 and the third day's 05:00 to 06:00.
const AI_SESSIONS: [(i64, i64); 2] = [
    (T0 + DAY + 10 * H, T0 + DAY + 12 * H),
    (T0 + 2 * DAY + 5 * H, T0 + 2 * DAY + 6 * H),
];

/// A seeded store (see the module documentation).
struct Store {
    db: PathBuf,
    _dir: TestDir,
}

impl Store {
    /// The store of an AM5 desktop.
    fn build(name: &str) -> Store {
        Store::build_as(name, Profile::Amd)
    }

    /// The store of `profile`.
    fn build_as(name: &str, profile: Profile) -> Store {
        let dir = TestDir::new(name);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).expect("data directory");
        let db = data.join(crate::datadir::DB_FILE);
        // One stage commit per 4 h of ticks: the store is written in a few commits, not one per default interval.
        let policy = StagePolicy {
            interval_us: 4 * H * 1_000_000,
            max_pending_samples: 1 << 18,
            ..StagePolicy::default()
        };
        let mut w = Writer::new(open(&db, Access::ReadWrite).expect("open"), policy);
        crate::analytics::tests::no_flush(&w);
        w.register_group(FAST, "1s", 1_000_000).expect("group");
        let gl = LABEL_GROUP.id;
        w.register_group(gl, LABEL_GROUP.name, LABEL_GROUP.period_us)
            .expect("label group");
        let since = ts(T0);
        let mut reg = |metric: &str, entity: EntityKey, source: &str, group: GroupId| -> SeriesId {
            let mut d = metrics::desc(metric, entity, source).expect("series");
            if d.kind == SeriesKind::Delta {
                d.counter_bits = Some(64);
            }
            w.register_series(&d, group, since).expect("register")
        };
        let (sys, mem, pkg) = (
            EntityKey::system(),
            EntityKey::memory(),
            EntityKey::cpu_package(0),
        );
        let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
        let nvme = EntityKey::disk(NVME.0, NVME.1).expect("disk");
        let (igpu, dgpu) = (
            EntityKey::gpu(IGPU).expect("gpu"),
            EntityKey::gpu(DGPU).expect("gpu"),
        );
        let (wifi, wired) = (
            EntityKey::net(WIFI).expect("net"),
            EntityKey::net(WIRED).expect("net"),
        );
        let fast: Vec<(SeriesId, Kind)> = vec![
            (reg("mem.total", mem.clone(), "pdh-mem", FAST), Kind::Total),
            (
                reg("mem.commit.limit", mem.clone(), "pdh-mem", FAST),
                Kind::Limit,
            ),
            (
                reg("mem.commit", mem.clone(), "pdh-mem", FAST),
                Kind::Commit,
            ),
            (
                reg("mem.available", mem.clone(), "pdh-mem", FAST),
                Kind::Available,
            ),
            (
                reg("mem.pagefile.usage", mem, "pdh-mem", FAST),
                Kind::Pagefile,
            ),
            (
                reg("cpu.voltage.soc", pkg.clone(), "rmsdk", FAST),
                Kind::Soc,
            ),
            (reg("disk.crc_errors", hdd.clone(), "ata", FAST), Kind::Crc),
            (reg("disk.reallocated", hdd, "ata", FAST), Kind::Zero),
            (
                reg("disk.media_errors", nvme.clone(), "nvme", FAST),
                Kind::Zero,
            ),
            (
                reg("disk.critical_warning", nvme.clone(), "nvme", FAST),
                Kind::Warning,
            ),
            (reg("disk.spare", nvme.clone(), "nvme", FAST), Kind::Spare),
            (reg("disk.wear", nvme.clone(), "nvme", FAST), Kind::Wear),
            (reg("disk.temp", nvme.clone(), "nvme", FAST), Kind::DiskTemp),
            (
                reg("disk.throttle.time", nvme, "nvme", FAST),
                Kind::Throttle,
            ),
            (reg("power.saver", sys.clone(), "power", FAST), Kind::Saver),
            (
                reg("power.effective_mode", sys.clone(), "power", FAST),
                Kind::Mode,
            ),
            (reg("power.ac", sys.clone(), "battery", FAST), Kind::Ac),
            (reg("net.rx", wifi.clone(), "iphlp", FAST), Kind::WifiRx),
            (reg("net.tx", wifi.clone(), "iphlp", FAST), Kind::Idle),
            (reg("net.wifi.rssi", wifi, "wlan", FAST), Kind::Rssi),
            (reg("net.rx", wired.clone(), "iphlp", FAST), Kind::WiredRx),
            (reg("net.tx", wired.clone(), "iphlp", FAST), Kind::Idle),
            (reg("net.link.rx", wired, "iphlp", FAST), Kind::Link),
            (reg("gpu.util.3d", igpu.clone(), "pdh", FAST), Kind::Util3d),
            (
                reg(
                    "gpu.util.3d",
                    EntityKey::gpu(IGPU_AGAIN).expect("gpu"),
                    "pdh",
                    FAST,
                ),
                Kind::Idle,
            ),
            (
                reg("gpu.util.video_codec", igpu.clone(), "pdh", FAST),
                Kind::Idle,
            ),
            (reg("gpu.util.compute", igpu, "pdh", FAST), Kind::Idle),
            (
                reg("gpu.vram.dedicated", dgpu.clone(), "pdh", FAST),
                Kind::Vram,
            ),
            (reg("gpu.temp", dgpu, "d3dkmt", FAST), Kind::GpuTemp),
            (reg("cpu.pl1.limit", pkg.clone(), "pawnio", FAST), Kind::Pl1),
            (reg("cpu.pl2.limit", pkg.clone(), "pawnio", FAST), Kind::Pl2),
            (reg("cpu.pl1.time", pkg.clone(), "pawnio", FAST), Kind::Tau),
            (reg("cpu.throttle", pkg.clone(), "pawnio", FAST), Kind::Mask),
            (reg("cpu.tctl", pkg.clone(), "rmsdk", FAST), Kind::Tctl),
            (reg("cpu.power.package", pkg, "emi", FAST), Kind::Power),
            (
                reg("self.cpu.time", sys.clone(), "collector", FAST),
                Kind::SelfCpu,
            ),
            (
                reg("self.mem.working_set", sys.clone(), "collector", FAST),
                Kind::SelfWs,
            ),
            (
                reg("self.mem.private", sys.clone(), "collector", FAST),
                Kind::SelfPrivate,
            ),
            (
                reg("self.handles", sys.clone(), "collector", FAST),
                Kind::Handles,
            ),
            (
                reg("self.threads", sys.clone(), "collector", FAST),
                Kind::Threads,
            ),
            (
                reg("self.relabel.busy", sys.clone(), "collector", FAST),
                Kind::Idle,
            ),
        ];
        let labels: Vec<(SeriesId, Kind)> = vec![
            (
                reg("label.state", sys.clone(), "analytics", gl),
                Kind::State,
            ),
            (reg("label.workload", sys, "analytics", gl), Kind::Workload),
        ];
        let frame = |group: GroupId, t: i64, series: &[(SeriesId, Kind)]| {
            let mut samples: Vec<(SeriesId, Sample)> = series
                .iter()
                .map(|(id, kind)| {
                    (
                        *id,
                        Sample {
                            value: Some(value(profile, *kind, t)),
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect();
            samples.sort_by_key(|(id, _)| *id);
            GroupFrame {
                group,
                tick: ts(t),
                samples,
            }
        };
        let mut t = T0;
        while t < END {
            w.accept(&frame(FAST, t, &fast)).expect("accept");
            w.accept(&frame(gl, t, &labels)).expect("accept");
            t += STEP;
        }
        for (start, end) in AI_SESSIONS {
            let seconds = u32::try_from(end - start).unwrap_or(u32::MAX);
            assert!(
                w.record_session(SessionRow {
                    workload: Workload::Ai.code(),
                    start: ts(start),
                    end: ts(end),
                    seconds,
                    version: 1,
                    states: vec![(LabelState::Limited.code(), seconds)],
                    limiters: Vec::new(),
                    peaks: Vec::new(),
                    means: Vec::new(),
                    top: vec![("ollama.exe".to_owned(), 0.9)],
                    fps_p50: None,
                    fps_p1: None,
                    game: None,
                    fps_capped: None,
                }),
                "session"
            );
        }
        let wifi_key = EntityKey::net(WIFI).expect("net");
        let wired_key = EntityKey::net(WIRED).expect("net");
        let processor: &[(&str, &str)] = match profile {
            Profile::Amd => &[
                ("cpu.vendor", "AuthenticAMD"),
                ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
            ],
            Profile::Intel => &[
                ("cpu.vendor", "GenuineIntel"),
                ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
            ],
            Profile::Laptop => &[
                ("cpu.vendor", "GenuineIntel"),
                ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900HX"),
                ("cpu.hybrid", "yes"),
                ("system.lid", "yes"),
                ("power.plan", "Power saver"),
                ("game_mode", "on"),
            ],
        };
        let items: Vec<InvItem> = processor
            .iter()
            .chain(
                [
                    ("gpu.0.kind", "discrete"),
                    ("gpu.0.device", "1002:7550"),
                    ("gpu.0.vram", "16 GiB"),
                    ("gpu.1.kind", "integrated"),
                    ("gpu.1.device", "1002:13C0"),
                    ("gpu.1.vram", "2 GiB"),
                    ("net.0.entity", wifi_key.as_str()),
                    ("net.0.kind", "wifi"),
                    ("net.1.entity", wired_key.as_str()),
                    ("net.1.kind", "wired"),
                    ("net.1.speed_max", "1000 Mbit/s"),
                ]
                .iter(),
            )
            .map(|(k, v)| InvItem::new(k, v).expect("item"))
            .collect();
        w.record_inventory(&Snapshot::new(ts(T0), items).expect("snapshot"))
            .expect("inventory");
        w.stage().expect("stage");
        // The daily job: the first two days compacted, the third day's 00:00 and 04:00 blocks sealed.
        w.run_daily(ts(END), &JobPolicy::default())
            .expect("daily job");
        w.seal_due(ts(END)).expect("seal");
        w.stage().expect("stage");
        let starts: Vec<i64> = {
            let conn = w.connection();
            let mut st = conn
                .prepare("SELECT block_start FROM raw_ticks WHERE sample_group = ?1 ORDER BY block_start")
                .expect("query");
            st.query_map([i64::from(FAST.0)], |r| r.get::<_, i64>(0))
                .expect("rows")
                .map(|r| r.expect("row") / 1_000_000)
                .collect()
        };
        assert_eq!(
            starts,
            [T0, DAY1, T0 + 2 * DAY, LAST],
            "two compacted days and two sealed 4 h blocks"
        );
        drop(w);
        Store { db, _dir: dir }
    }

    fn view(&self) -> StoreView {
        StoreView::open(&self.db).expect("view")
    }

    fn entry(&self, metric: &str, entity: &EntityKey) -> SeriesEntry {
        self.view()
            .series()
            .expect("catalogue")
            .into_iter()
            .find(|e| e.metric == metric && e.entity == entity.as_str())
            .expect("series")
    }

    /// Spoils the chunk of the series `metric` of `entity` in the block that starts at `block` (s): its last byte (in its
    /// checksum) flipped, checked to read as a block that does not decode. Returns what [`Store::restore`] puts back.
    fn spoil(&self, metric: &str, entity: &EntityKey, block: i64) -> (i64, Vec<u8>) {
        let e = self.entry(metric, entity);
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let (id, data): (i64, Vec<u8>) = conn
            .query_row(
                "SELECT id, data FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
                (i64::from(e.id.0), block * 1_000_000),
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
        drop(conn);
        let read = self
            .view()
            .read_series(e.id, ts(block), ts(block + DAY))
            .expect("read");
        assert!(
            read.corrupt.iter().any(|c| c.ts == ts(block)),
            "{metric} does not decode"
        );
        (id, data)
    }

    /// Puts back the chunk [`Store::spoil`] spoiled.
    fn restore(&self, (id, data): (i64, Vec<u8>)) {
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let changed = conn
            .execute("UPDATE raw_chunk SET data = ?1 WHERE id = ?2", (data, id))
            .expect("restore");
        assert_eq!(changed, 1, "restored");
    }

    /// `read` of the store with the chunk of `metric` of `entity` in `block` spoiled, then put back.
    fn spoiled<T>(
        &self,
        (metric, entity, block): (&str, &EntityKey, i64),
        read: impl Fn(&Store) -> T,
    ) -> T {
        self.spoiled_all(&[(metric, entity, block)], read)
    }

    /// `read` of the store with the chunks of `spoils` spoiled together, then put back.
    fn spoiled_all<T>(&self, spoils: &[(&str, &EntityKey, i64)], read: impl Fn(&Store) -> T) -> T {
        let saved: Vec<(i64, Vec<u8>)> = spoils
            .iter()
            .map(|(metric, entity, block)| self.spoil(metric, entity, *block))
            .collect();
        let out = read(self);
        for s in saved.into_iter().rev() {
            self.restore(s);
        }
        out
    }

    /// Item 529: `read` of the store intact, with the chunk of `metric` of `entity` in `block` spoiled in place, and with
    /// that chunk moved to quarantine (`quarantine::move_row`, as the daily job moves the rows its steps report), each
    /// as text; the third without the words the quarantine adds to the causes. The chunk is put back after.
    fn quarantined_reads<T: std::fmt::Debug>(
        &self,
        (metric, entity, block): (&str, &EntityKey, i64),
        read: impl Fn(&Store) -> T,
    ) -> (String, String, String) {
        let intact = format!("{:?}", read(self));
        let (id, data) = self.spoil(metric, entity, block);
        let spoiled = format!("{:?}", read(self));
        let e = self.entry(metric, entity);
        let row = self
            .view()
            .read_series(e.id, ts(block), ts(block + DAY))
            .expect("read")
            .corrupt
            .into_iter()
            .find(|c| c.ts == ts(block))
            .expect("the spoiled chunk");
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let columns: (i64, i64, i64, Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT series, block_start, valid_count, min_value, max_value FROM raw_chunk WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .expect("chunk row");
        let moved = perfy_store::quarantine::move_row(&conn, &row)
            .expect("move")
            .expect("moved");
        let quarantined = format!("{:?}", read(self))
            .replace(" and was moved to quarantine", "")
            .replace("quarantined: true", "quarantined: false");
        let (series, start, valid, min, max) = columns;
        conn.execute("DELETE FROM quarantine WHERE id = ?1", [moved])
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
        (intact, spoiled, quarantined)
    }

    /// The starts (s) of the stored blocks of the series `metric` of `entity`.
    fn blocks(&self, metric: &str, entity: &EntityKey) -> Vec<i64> {
        let e = self.entry(metric, entity);
        let conn = open(&self.db, Access::ReadOnly).expect("open");
        let mut st = conn
            .prepare("SELECT block_start FROM raw_chunk WHERE series = ?1 ORDER BY block_start")
            .expect("query");
        st.query_map([i64::from(e.id.0)], |r| r.get::<_, i64>(0))
            .expect("rows")
            .map(|r| r.expect("row") / 1_000_000)
            .collect()
    }

    /// Item 617: the chunk of the series `metric` of `entity` in the block that starts at `block` (s) spoiled and moved
    /// to quarantine, left there (the store is the test's own, never put back): what the daily job leaves of a chunk
    /// that does not decode.
    fn quarantine_chunk(&self, metric: &str, entity: &EntityKey, block: i64) {
        self.spoil(metric, entity, block);
        let e = self.entry(metric, entity);
        let row = self
            .view()
            .read_series(e.id, ts(block), ts(block + DAY))
            .expect("read")
            .corrupt
            .into_iter()
            .find(|c| c.ts == ts(block))
            .expect("the spoiled chunk");
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        perfy_store::quarantine::move_row(&conn, &row)
            .expect("move")
            .expect("moved");
    }

    /// Item 617: the ticks row of the sample group `group` in the block that starts at `block` (s) spoiled and moved to
    /// quarantine, left there, as [`Store::quarantine_chunk`] does for a chunk. `series` is a series of the group,
    /// whose read reports the spoiled row.
    fn quarantine_ticks(&self, group: GroupId, series: (&str, &EntityKey), block: i64) {
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let (id, mut data): (i64, Vec<u8>) = conn
            .query_row(
                "SELECT id, data FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
                (i64::from(group.0), block * 1_000_000),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("ticks row");
        if let Some(last) = data.last_mut() {
            *last ^= 0xFF;
        }
        conn.execute("UPDATE raw_ticks SET data = ?1 WHERE id = ?2", (data, id))
            .expect("spoil");
        let e = self.entry(series.0, series.1);
        let row = self
            .view()
            .read_series(e.id, ts(block), ts(block + DAY))
            .expect("read")
            .corrupt
            .into_iter()
            .find(|c| c.origin == perfy_store::quarantine::Origin::RawTicks && c.ts == ts(block))
            .expect("the spoiled ticks row");
        perfy_store::quarantine::move_row(&conn, &row)
            .expect("move")
            .expect("moved");
    }

    fn evaluate(&self) -> Evaluation {
        evaluate(&self.view(), ts(END)).expect("evaluate")
    }
}

/// The day-0 item of `rule`.
fn day0(e: &Evaluation, rule: RuleId) -> &Item {
    e.day0.item(rule, Check::DayZero).expect("item")
}

/// The Inputs line that starts with `start`.
fn inputs_line<'a>(e: &'a Evaluation, start: &str) -> &'a str {
    e.inputs
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no line {start:?} in\n{}", e.inputs))
}

/// The start of the cause a reader names for the block of `metric` that starts at `block` (s).
fn cause(metric: &str, block: i64) -> String {
    format!(
        "{metric}: the block of {} does not decode",
        crate::format::utc(ts(block))
    )
}

/// D4: with the second day's `mem.commit` chunk spoiled, the commit readings of that day are not read: the peaks at
/// 95 % of the other two days stay, and D4 concludes nothing, since the day it cannot read may hold the third day of
/// the recurrence (the store intact has three days at 95 %, and D4 advises a page file size). Before, that day read as
/// a day without commit data, and D4 said that the pressure did not recur often enough.
#[test]
fn d4_concludes_nothing_from_commit_readings_that_do_not_decode() {
    let store = Store::build("points-d4-commit");
    let intact = store.evaluate();
    let d4 = day0(&intact, RuleId::D4);
    assert_eq!(d4.state, State::Advised, "{}", d4.summary);
    let mem = EntityKey::memory();
    let spoiled = store.spoiled(("mem.commit", &mem, DAY1), Store::evaluate);
    let d4 = day0(&spoiled, RuleId::D4);
    assert_eq!(d4.state, State::InsufficientEvidence, "{}", d4.summary);
    assert!(
        d4.summary.starts_with(
            "The readings of the commit charge (the memory programs reserved) over 24 h of the last 7 days could \
             not be read"
        ),
        "{}",
        d4.summary
    );
    assert!(
        d4.missing
            .iter()
            .any(|m| m.contains(&cause("mem.commit", DAY1))),
        "{:?}",
        d4.missing
    );
    let line = inputs_line(&spoiled, "memory over the last 7 days:");
    assert!(
        line.contains("86400 s not read, left out") && line.contains(&cause("mem.commit", DAY1)),
        "{line}"
    );
}

/// Review 530-tests-4 and 530-tests-7: the other memory series. A `mem.commit.limit` block that does not decode leaves
/// its seconds without a limit, so D4 concludes nothing and names the commit limit (not "the commit charge readings");
/// a `mem.available` block leaves the RAM's shortage not known in the advised item; a `mem.pagefile.usage` block feeds
/// only the evidence and is named in the Inputs line. Before, the limit's day read as a day without commit data, and
/// the advised item said that the commit limit ran short, not the RAM.
#[test]
fn d4_names_the_limit_available_and_page_file_readings_it_could_not_read() {
    let store = Store::build("points-d4-series");
    let mem = EntityKey::memory();
    let limit = store.spoiled(("mem.commit.limit", &mem, DAY1), Store::evaluate);
    let d4 = day0(&limit, RuleId::D4);
    assert_eq!(d4.state, State::InsufficientEvidence, "{}", d4.summary);
    assert!(
        d4.summary.starts_with(
            "The readings of the commit limit over 24 h of the last 7 days could not be read"
        ),
        "{}",
        d4.summary
    );
    assert!(
        inputs_line(&limit, "memory over the last 7 days:")
            .contains(&cause("mem.commit.limit", DAY1)),
        "{}",
        limit.inputs
    );
    let intact = store.evaluate();
    assert!(
        day0(&intact, RuleId::D4)
            .summary
            .contains("the commit limit ran short, not the RAM"),
        "{}",
        day0(&intact, RuleId::D4).summary
    );
    let available = store.spoiled(("mem.available", &mem, DAY1), Store::evaluate);
    let d4 = day0(&available, RuleId::D4);
    assert_eq!(d4.state, State::Advised, "{}", d4.summary);
    assert!(
        d4.summary.contains(
            "Some readings of the available memory could not be read, so whether the RAM was short too is not known."
        ) && !d4.summary.contains("ran short, not the RAM"),
        "{}",
        d4.summary
    );
    assert!(
        d4.missing
            .iter()
            .any(|m| m.contains(&cause("mem.available", DAY1))),
        "{:?}",
        d4.missing
    );
    let pagefile = store.spoiled(("mem.pagefile.usage", &mem, DAY1), Store::evaluate);
    assert_eq!(day0(&pagefile, RuleId::D4).state, State::Advised);
    assert!(
        inputs_line(&pagefile, "memory over the last 7 days:")
            .contains(&cause("mem.pagefile.usage", DAY1)),
        "{}",
        pagefile.inputs
    );
}

/// D4: with the newest block of `mem.total` spoiled, the RAM Windows sees now is not known, so D4 does not size the page
/// file it advises on the store intact (review 530-tests-3: the store intact is advised, so the test shows the sizing
/// withheld). Before, the RAM of the block before it was taken for the RAM now (LC-07). An older block of the series
/// changes nothing D4 reads.
#[test]
fn d4_sizes_nothing_when_the_newest_ram_reading_does_not_decode() {
    let store = Store::build("points-d4-ram");
    let mem = EntityKey::memory();
    let intact = store.evaluate();
    let d4 = day0(&intact, RuleId::D4);
    assert_eq!(d4.state, State::Advised, "{}", d4.summary);
    assert!(
        d4.actions.iter().any(|a| a.contains("as the initial size")),
        "{:?}",
        d4.actions
    );
    let spoiled = store.spoiled(("mem.total", &mem, LAST), Store::evaluate);
    let d4 = day0(&spoiled, RuleId::D4);
    assert_eq!(d4.state, State::InsufficientEvidence, "{}", d4.summary);
    assert!(
        d4.summary
            .contains("the newest reading of the RAM Windows sees could not be read")
            && d4.actions.is_empty(),
        "{}",
        d4.summary
    );
    assert!(
        d4.missing
            .iter()
            .any(|m| m.contains(&cause("mem.total", LAST))),
        "{:?}",
        d4.missing
    );
    let older = store.spoiled(("mem.total", &mem, DAY1), Store::evaluate);
    assert_eq!(day0(&older, RuleId::D4).state, State::Advised);
    assert!(
        !inputs_line(&older, "memory over the last 7 days:").contains("not read"),
        "{}",
        older.inputs
    );
}

/// D4's cause (I3, item 575): with the first day's `label.workload` chunk spoiled, the labels of that day's high-commit
/// seconds are not known: they are left out, the other two days' labels count, and the Inputs paragraph names the day
/// and the block. Before item 530, those seconds read as seconds without a label; from item 530 to item 575, the block
/// was a read error of the labels of the whole window. A spoiled label block without a high-commit second leaves out
/// nothing: the third day's first block (00:00 to 04:00), which the cause reads since that day holds high-commit
/// seconds from 04:00 (review 530-tests-9: a block of a day the cause does not read showed nothing).
#[test]
fn d4_leaves_out_the_labels_of_the_day_of_a_label_block_that_does_not_decode() {
    let store = Store::build("points-d4-labels");
    let sys = EntityKey::system();
    assert_eq!(
        (
            d4_labels(&store),
            store.spoiled(("label.workload", &sys, T0), d4_labels),
            store.spoiled(("label.workload", &sys, T0 + 2 * DAY), d4_labels),
        ),
        (
            D4Labels::intact(),
            D4Labels::first_day_left_out(),
            D4Labels::intact()
        )
    );
}

/// Item 575 (BC-3494, AGENTS.md section 15): the first day's `label.workload` block moved to quarantine leaves out the
/// labels of that day's high-commit seconds only, as the block in place does, and the Inputs paragraph names it.
/// Before, the labels of the whole window were a read error for as long as the quarantine row stayed in D4's window
/// (7 days), where a block that does not decode in place is moved by the next daily job.
#[test]
fn d4_leaves_out_the_labels_of_the_day_of_a_quarantined_label_block() {
    let store = Store::build("points-d4-labels-quarantine");
    let (_, spoiled, quarantined) =
        store.quarantined_reads(("label.workload", &EntityKey::system(), T0), d4_labels);
    let expected = format!("{:?}", D4Labels::first_day_left_out());
    assert_eq!((spoiled, quarantined), (expected.clone(), expected));
}

/// Item 575: with the labels of every day that holds high-commit seconds left out, no label is read for them, and D4
/// names the missing input (I3) in words that hold for both causes, a read error or days left out (review
/// 575-correctness-1: "a read error" named a cause the Inputs line did not show).
#[test]
fn d4_names_the_labels_missing_when_every_day_of_high_seconds_is_left_out() {
    let store = Store::build("points-d4-labels-all");
    let sys = EntityKey::system();
    let spoils = [
        ("label.workload", &sys, T0),
        ("label.workload", &sys, DAY1),
        ("label.workload", &sys, LAST),
    ];
    let read = store.spoiled_all(&spoils, |s| {
        let missing = day0(&s.evaluate(), RuleId::D4)
            .missing
            .iter()
            .any(|m| m == perfy_analyze::advice::rules::D4_LABELS_MISSING);
        (d4_labels(s), missing)
    });
    assert_eq!(
        read,
        (
            D4Labels {
                labels: Vec::new(),
                not_read: 720,
                unread: true,
                line: Some(format!(
                    "{D4_LABELS_LINE}: 3 days left out, a block of the labels did not read ({}",
                    cause("label.workload", T0)
                )),
            },
            true
        )
    );
}

const D4_LABELS_LINE: &str = "workload labels of the high-commit seconds";

/// D4's workload labels of the high-commit seconds (`CommitDetail::labels`, `labels_unread`) and their Inputs line,
/// up to the reason of its cause, if any.
#[derive(Debug, PartialEq)]
struct D4Labels {
    labels: Vec<(Option<Workload>, u64)>,
    /// `CommitDetail::labels_not_read`: the high seconds of the days left out (review 575-tests-1).
    not_read: u64,
    unread: bool,
    line: Option<String>,
}

impl D4Labels {
    /// The store intact: 240 high-commit seconds a day (two hours at one tick every 30 s), labelled Other, but for the
    /// third day's 05:00 to 06:00 (120 s), labelled AI.
    fn intact() -> D4Labels {
        D4Labels {
            labels: vec![(Some(Workload::Ai), 120), (Some(Workload::Other), 600)],
            not_read: 0,
            unread: false,
            line: None,
        }
    }

    /// The first day's labels left out, its 240 high seconds counted as not read, named by the cause of its block.
    fn first_day_left_out() -> D4Labels {
        D4Labels {
            labels: vec![(Some(Workload::Ai), 120), (Some(Workload::Other), 360)],
            not_read: 240,
            unread: false,
            line: Some(format!(
                "{D4_LABELS_LINE}: 1 day left out, a block of the labels did not read ({}",
                cause("label.workload", T0)
            )),
        }
    }
}

/// [`D4Labels`] of `s`: from D4's memory read and from the evaluation's Inputs paragraph.
fn d4_labels(s: &Store) -> D4Labels {
    let view = s.view();
    let summary =
        crate::advice_cmd::memory_read(&view, ts(END), &crate::advice_cmd::StressHours::default())
            .expect("memory")
            .expect("summary");
    const CUT: &str = " does not decode";
    let line = s
        .evaluate()
        .inputs
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(D4_LABELS_LINE))
        .map(|l| match l.find(CUT) {
            Some(i) => l.get(..i + CUT.len()).unwrap_or(l).to_owned(),
            None => l.to_owned(),
        });
    D4Labels {
        labels: summary.detail.labels,
        not_read: summary.detail.labels_not_read,
        unread: summary.detail.labels_unread,
        line,
    }
}

/// D2: the SoC voltage leaves out a block that does not decode and names it. In the last 24 h it makes the recent peak
/// not known, so a peak above the limit is never "back within" it (the store intact has 1.35 V on the first day and
/// 1.10 V over the last 24 h). Before, the recent peak came from the other readings of the last 24 h. The block of the
/// peak spoiled leaves the peak out (1.10 V) and is named; what the SoC voltage item and D2's note say of it is in
/// [`the_soc_voltage_item_concludes_nothing_from_readings_that_do_not_decode`] and the rules' tests.
#[test]
fn the_soc_voltage_names_a_block_that_does_not_decode_and_knows_no_recent_peak_over_it() {
    let store = Store::build("points-soc");
    let pkg = EntityKey::cpu_package(0);
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::soc_voltage(&view, &entries, ts(END)).expect("read")
    };
    let intact = read(&store);
    let s = intact.summary.expect("summary");
    assert_eq!((s.peak_volts, s.recent_peak_volts), (1.35, Some(1.10)));
    assert!(intact.not_read.is_empty());
    let recent = store.spoiled(("cpu.voltage.soc", &pkg, LAST), read);
    let s = recent.summary.expect("summary");
    assert_eq!((s.peak_volts, s.recent_peak_volts), (1.35, None));
    let entries = recent.not_read.entries();
    assert!(
        matches!(entries.as_slice(), [n] if n.metric == "cpu.voltage.soc" && n.seconds == 4 * 3600
            && n.cause.starts_with(&cause("cpu.voltage.soc", LAST))),
        "{entries:?}"
    );
    let peak = store.spoiled(("cpu.voltage.soc", &pkg, T0), read);
    let s = peak.summary.expect("summary");
    assert_eq!((s.peak_volts, s.recent_peak_volts), (1.10, Some(1.10)));
    assert_eq!(peak.not_read.seconds().seconds, 86_400);
}

/// D6: with the second day's `disk.crc_errors` chunk spoiled, the two rises of that day are not read, and D6 judges
/// nothing of the count (the store intact advises a cable check). Before, the count read 5 then 7, one rise, which D6
/// watched as a single event; a count that did not rise read as no link error.
#[test]
fn d6_judges_no_link_error_count_with_readings_that_do_not_decode() {
    let store = Store::build("points-d6");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    assert_eq!(day0(&store.evaluate(), RuleId::D6).state, State::Advised);
    let spoiled = store.spoiled(("disk.crc_errors", &hdd, DAY1), Store::evaluate);
    let d6 = day0(&spoiled, RuleId::D6);
    assert_eq!(d6.state, State::InsufficientEvidence, "{}", d6.summary);
    assert!(
        d6.summary.contains(&format!(
            "The SATA link error count of {} has readings that could not be read",
            HDD.0
        )),
        "{}",
        d6.summary
    );
    assert!(
        inputs_line(&spoiled, "disks with health series:")
            .contains(&cause("disk.crc_errors", DAY1)),
        "{}",
        spoiled.inputs
    );
}

/// D16: with the newest block of the NVMe drive's `disk.critical_warning` spoiled, its newest warning is not known, and
/// D16 judges nothing of that drive (the store intact advises a backup: the newest reading reports degraded
/// reliability). Before, the newest block not decoding read as no warning reading, and D16 said that no drive reports
/// a warning. The drive's other readings are still read: its wear stays evidence.
#[test]
fn d16_judges_no_drive_whose_newest_warning_does_not_decode() {
    let store = Store::build("points-d16-warning");
    let nvme = EntityKey::disk(NVME.0, NVME.1).expect("disk");
    assert_eq!(day0(&store.evaluate(), RuleId::D16).state, State::Advised);
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::drive_health(&view, &entries, ts(END)).expect("read")
    };
    let (drives, not_read) = store.spoiled(("disk.critical_warning", &nvme, LAST), read);
    let d = drives
        .iter()
        .find(|d| d.model == NVME.0)
        .expect("the NVMe drive");
    assert_eq!(d.critical_warning, None);
    assert!(d.wear.is_some());
    assert!(
        not_read
            .entries()
            .iter()
            .any(|n| n.metric == "disk.critical_warning" && n.entity == NVME.0),
        "{not_read:?}"
    );
    let spoiled = store.spoiled(("disk.critical_warning", &nvme, LAST), Store::evaluate);
    let d16 = day0(&spoiled, RuleId::D16);
    assert_eq!(d16.state, State::InsufficientEvidence, "{}", d16.summary);
    assert!(
        d16.summary.contains(&format!(
            "The health readings of the {} drive could not all be read",
            NVME.0
        )),
        "{}",
        d16.summary
    );
    // Review 530-tests-4: the Inputs line of the drive health names the block.
    assert!(
        inputs_line(&spoiled, RuleId::D16.title()).contains(&format!(
            "drives with readings; 14400 s not read, left out ({}",
            cause("disk.critical_warning", LAST)
        )),
        "{}",
        spoiled.inputs
    );
}

/// D16 (BC-3404): with the second day's chunk of the SATA disk's `disk.reallocated` spoiled, that disk is not judged
/// (a rise may be in it), and the NVMe drive's warning is still advised: the block leaves out what its series feeds,
/// not the other drive's verdict. Before, the count read as a count that never rose.
#[test]
fn d16_leaves_out_only_the_drive_whose_count_does_not_decode() {
    let store = Store::build("points-d16-count");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let spoiled = store.spoiled(("disk.reallocated", &hdd, DAY1), Store::evaluate);
    let d16 = day0(&spoiled, RuleId::D16);
    assert_eq!(d16.state, State::Advised, "{}", d16.summary);
    assert!(
        d16.notes.iter().any(|n| n.contains(&format!(
            "The health readings of the {} drive could not all be read",
            HDD.0
        ))),
        "{:?}",
        d16.notes
    );
    assert!(
        d16.missing
            .iter()
            .any(|m| m.contains(&cause("disk.reallocated", DAY1))),
        "{:?}",
        d16.missing
    );
}

/// D18: with the third day's first block of `power.effective_mode` spoiled, the newest power mode may be in it (the
/// newest block holds only Game Mode, which hides the mode), so it is not known, and named. Before, the second day's
/// mode was taken for the newest.
#[test]
fn d18_takes_no_older_power_mode_for_the_newest() {
    let store = Store::build("points-d18");
    let sys = EntityKey::system();
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::power_state(&view, &entries, ts(END)).expect("read")
    };
    let (intact, _) = read(&store);
    let mode = intact.and_then(|p| p.mode).expect("mode");
    assert_eq!((mode.at, mode.value), (ts(LAST - STEP), 3.0));
    let (spoiled, not_read) = store.spoiled(("power.effective_mode", &sys, T0 + 2 * DAY), read);
    assert_eq!(spoiled.and_then(|p| p.mode), None);
    assert!(
        not_read
            .entries()
            .iter()
            .any(|n| n.metric == "power.effective_mode"),
        "{not_read:?}"
    );
    let e = store.spoiled(
        ("power.effective_mode", &sys, T0 + 2 * DAY),
        Store::evaluate,
    );
    let d18 = day0(&e, RuleId::D18);
    // Review 530-tests-6: D18 says that the newest reading could not be read, never that it has none, and names the
    // block.
    assert!(
        d18.summary.contains(
            "The newest reading of the power mode could not be read, so it is not checked."
        ) && !d18.summary.contains("no recent reading of the power mode"),
        "{}",
        d18.summary
    );
    assert!(
        d18.missing
            .iter()
            .any(|m| m.contains(&cause("power.effective_mode", T0 + 2 * DAY))),
        "{:?}",
        d18.missing
    );
    assert!(
        inputs_line(&e, RuleId::D16.title()).contains(&cause("power.effective_mode", T0 + 2 * DAY)),
        "{}",
        e.inputs
    );
}

/// D19: with the newest block of the wired adapter's `net.link.rx` spoiled, its newest link speed is not known, and D19
/// says that whether its link fell back is not known (the store intact: 1 Gbit/s, no link fell back). Before, the
/// adapter read as one without a link, and D19 said that no adapter other than Wi-Fi had a link.
#[test]
fn d19_says_nothing_of_a_link_whose_newest_speed_does_not_decode() {
    let store = Store::build("points-d19");
    let wired = EntityKey::net(WIRED).expect("net");
    let intact = day0(&store.evaluate(), RuleId::D19).clone();
    assert_eq!(intact.state, State::Ok, "{}", intact.summary);
    let spoiled = store.spoiled(("net.link.rx", &wired, LAST), Store::evaluate);
    let d19 = day0(&spoiled, RuleId::D19);
    assert_eq!(d19.state, State::InsufficientEvidence, "{}", d19.summary);
    assert!(
        d19.summary.contains(
            "The newest link speed of a network adapter other than Wi-Fi could not be read"
        ),
        "{}",
        d19.summary
    );
    // Review 530-tests-4: the Inputs line of the links names the block.
    assert!(
        inputs_line(&spoiled, RuleId::D16.title()).contains(&format!(
            "0 adapters; 14400 s not read, left out ({}",
            cause("net.link.rx", LAST)
        )),
        "{}",
        spoiled.inputs
    );
}

/// Review 530-tests-4 (BC-3443): a read error of D19's optional links read leaves every adapter not known, never "no
/// adapter other than Wi-Fi had a link" (the empty list the error passes): the evaluation passes D19 an entry for it.
#[test]
fn a_read_error_of_the_links_is_no_adapter_without_a_link() {
    use perfy_analyze::advice::inputs::{LinkKind, NetworkSummary, Telemetry};
    assert_eq!(crate::advice_cmd::links_read_error(None), None);
    let entry = crate::advice_cmd::links_read_error(Some(&"read: disk I/O error".to_owned()))
        .expect("entry");
    assert_eq!(
        (entry.metric.as_str(), entry.seconds, entry.cause.as_str()),
        ("net.link.rx", 0, "read: disk I/O error")
    );
    let network = NetworkSummary {
        from: ts(T0),
        to: ts(END),
        primary: LinkKind::Ethernet,
        wifi_rssi_median_dbm: None,
        wifi_degraded_episodes: None,
        wan_bound_episodes: None,
        wifi_degraded_days: None,
        episodes_window: None,
    };
    let read_error = |not_read| Telemetry {
        network: Some(network),
        not_read,
        ..Telemetry::default()
    };
    let without = perfy_analyze::advice::wired_link::d19(&read_error(Vec::new()));
    assert_eq!(without.state, State::NotApplicable, "{}", without.summary);
    let with = perfy_analyze::advice::wired_link::d19(&read_error(vec![entry]));
    assert_eq!(with.state, State::InsufficientEvidence, "{}", with.summary);
    assert!(
        with.missing
            .iter()
            .any(|m| m == "telemetry net.link.rx: could not be read (read: disk I/O error)"),
        "{:?}",
        with.missing
    );
}

/// D7: with the newest block of the wired interface's `net.rx` spoiled, the interface with the most traffic over the
/// last 24 h is not known (the store intact: the wired one), and D7 says so. Before, the Wi-Fi interface read as the
/// one with the most traffic.
#[test]
fn d7_names_no_primary_link_when_traffic_readings_do_not_decode() {
    let store = Store::build("points-d7");
    let wired = EntityKey::net(WIRED).expect("net");
    let intact = store.evaluate();
    assert_eq!(day0(&intact, RuleId::D7).state, State::NotApplicable);
    let spoiled = store.spoiled(("net.rx", &wired, LAST), Store::evaluate);
    let d7 = day0(&spoiled, RuleId::D7);
    assert_eq!(d7.state, State::InsufficientEvidence, "{}", d7.summary);
    assert!(
        d7.summary
            .contains("the link with the most traffic is not known"),
        "{}",
        d7.summary
    );
    let line = inputs_line(&spoiled, "primary network interface over the last 24 h:");
    assert!(
        line.contains("not known") && line.contains(&cause("net.rx", LAST)),
        "{line}"
    );
    // A block of the interface with the most traffic read only adds to its lead (BC-3404): D7 still names the link,
    // and the Inputs line the samples left out.
    let leader = store.spoiled(("net.rx", &wired, T0 + 2 * DAY), Store::evaluate);
    assert_eq!(day0(&leader, RuleId::D7).state, State::NotApplicable);
    let line = inputs_line(&leader, "primary network interface over the last 24 h:");
    assert!(
        line.contains("not Wi-Fi") && line.contains(&cause("net.rx", T0 + 2 * DAY)),
        "{line}"
    );
    // Review 530-tests-4: the signal of the interface read with the most traffic (the Wi-Fi one once the wired one's
    // newest block is spoiled) is read too, and its samples left out are counted with the traffic's: 4 h of the wired
    // traffic and the second day's 16 h of the window of the signal.
    let wifi = EntityKey::net(WIFI).expect("net");
    let signal = store.spoiled_all(
        &[("net.rx", &wired, LAST), ("net.wifi.rssi", &wifi, DAY1)],
        Store::evaluate,
    );
    let line = inputs_line(&signal, "primary network interface over the last 24 h:");
    assert!(line.contains("72000 s not read, left out"), "{line}");
    // No traffic of either interface read: the primary link is not known, never "no network telemetry".
    let all: Vec<(&str, &EntityKey, i64)> = [DAY1, T0 + 2 * DAY, LAST]
        .into_iter()
        .flat_map(|b| [("net.rx", &wired, b), ("net.rx", &wifi, b)])
        .collect();
    let none_read = store.spoiled_all(&all, Store::evaluate);
    let d7 = day0(&none_read, RuleId::D7);
    assert_eq!(d7.state, State::InsufficientEvidence, "{}", d7.summary);
    assert!(
        d7.summary
            .contains("the link with the most traffic is not known"),
        "{}",
        d7.summary
    );
}

/// D12, D13 and D14 (`advice_cpu`): each reader leaves out what a block that does not decode would decide and names it.
/// D14's PL1, raised in the newest block, is not known with that block spoiled (before, the PL1 of the block before was
/// taken for the newest). D12: the second day's `label.state` or first `gpu.util.3d` series spoiled leaves that day's
/// in-use seconds out of the integrated GPU's active seconds (the 3D engine was busy then), whatever the second series
/// of the same GPU holds there (BC-3404: before, its idle samples stood in for the seconds the first could not read).
/// D13: the second day's `power.ac` leaves its seconds on neither power source.
#[test]
fn the_cpu_telemetry_leaves_out_and_names_what_it_could_not_read() {
    let store = Store::build("points-cpu");
    let (pkg, sys) = (EntityKey::cpu_package(0), EntityKey::system());
    let igpu = EntityKey::gpu(IGPU).expect("gpu");
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        let inventory = view.latest_inventory().expect("inventory");
        crate::advice_cpu::cpu_telemetry(&view, &entries, inventory.as_ref(), ts(END))
            .expect("read")
    };
    let intact = read(&store);
    let limits = intact.telemetry.power_limits.expect("limits");
    assert_eq!(limits.pl1_w, Some(4095.875));
    let [igpu_use] = intact.telemetry.igpu_use.as_slice() else {
        panic!("{:?}", intact.telemetry.igpu_use);
    };
    let ac = intact.telemetry.ac.expect("power source");
    assert!(
        intact.igpu_not_read.is_empty()
            && intact.limits_not_read.is_empty()
            && intact.ac_not_read.is_empty()
    );
    let pl1 = store.spoiled(("cpu.pl1.limit", &pkg, LAST), read);
    assert_eq!(pl1.telemetry.power_limits.map(|l| l.pl1_w), Some(None));
    assert!(
        pl1.limits_not_read
            .seconds()
            .cause
            .is_some_and(|c| c.starts_with(&cause("cpu.pl1.limit", LAST)))
    );
    // A day of readings every 30 s: 2880 in-use seconds of that day are left out.
    for series in [("label.state", &sys), ("gpu.util.3d", &igpu)] {
        let day = store.spoiled((series.0, series.1, DAY1), read);
        let [u] = day.telemetry.igpu_use.as_slice() else {
            panic!("{:?}", day.telemetry.igpu_use);
        };
        assert_eq!(
            u.active_seconds,
            igpu_use.active_seconds - u64::try_from(DAY / STEP).unwrap_or(0),
            "{}",
            series.0
        );
        assert!(
            u.mean_3d < igpu_use.mean_3d,
            "{}: the busy hours are left out",
            series.0
        );
        assert!(
            day.igpu_not_read
                .seconds()
                .cause
                .is_some_and(|c| c.starts_with(&cause(series.0, DAY1))),
            "{:?}",
            day.igpu_not_read
        );
    }
    let power = store.spoiled(("power.ac", &sys, DAY1), read);
    let on_ac = power.telemetry.ac.expect("power source").on_ac_seconds;
    assert!(on_ac < ac.on_ac_seconds, "{on_ac}");
    assert_eq!(power.ac_not_read.seconds().seconds, 86_400);
    // Item 645 (BC-3881): the entry is D13's own, told apart from D18's entry of the same metric by its entity.
    let entries = power.ac_not_read.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        entries[0].entity,
        perfy_analyze::advice::inputs::AC_WINDOW_ENTITY
    );
    // D12: the integrated GPU in use on the store intact (its busy hours on the second day); with that day's 3D samples
    // spoiled, the others show almost no work, and D12 says that whether it is needed is not known. Before, it advised
    // giving back the reservation.
    let intact = store.evaluate();
    let d12 = day0(&intact, RuleId::D12);
    assert_eq!(d12.state, State::Ok, "{} {:?}", d12.summary, d12.missing);
    let e = store.spoiled(("gpu.util.3d", &igpu, DAY1), Store::evaluate);
    let d12 = day0(&e, RuleId::D12);
    assert_eq!(d12.state, State::InsufficientEvidence, "{}", d12.summary);
    assert!(
        inputs_line(&e, "integrated GPU over the last 7 days:")
            .contains(&cause("gpu.util.3d", DAY1)),
        "{}",
        e.inputs
    );
}

/// H1-03: the AI sessions' dedicated GPU memory leaves out a block that does not decode and names it: with the second
/// day's `gpu.vram.dedicated` spoiled, the second day's session has no peak (all of it is in that block) and its 2 h
/// are named in the Inputs paragraph. Before, the session read as one without a reading, and nothing said so.
#[test]
fn the_ai_sessions_vram_names_the_seconds_it_could_not_read() {
    let store = Store::build("points-ai-vram");
    let dgpu = EntityKey::gpu(DGPU).expect("gpu");
    let read = |s: &Store| {
        crate::workload_cmd::telemetry_read(
            &s.view(),
            ts(END),
            &crate::advice_cmd::StressHours::default(),
        )
        .expect("telemetry")
    };
    let (intact, notes) = read(&store);
    assert_eq!(
        intact.ai_vram_sessions.map(|p| p.highest),
        Some((12.0 * GIB) as u64)
    );
    assert!(notes.ai_vram_not_read.cause.is_none());
    let (spoiled, notes) = store.spoiled(("gpu.vram.dedicated", &dgpu, DAY1), read);
    assert_eq!(
        spoiled.ai_vram_sessions.map(|p| p.highest),
        Some((10.0 * GIB) as u64)
    );
    assert_eq!(notes.ai_vram_not_read.seconds, 2 * 3600);
    let parts = crate::workload_cmd::not_read_parts(&notes);
    assert!(
        matches!(parts.as_slice(), [p] if p.starts_with(&format!(
            "dedicated GPU memory during the AI sessions: 7200 s ({}",
            cause("gpu.vram.dedicated", DAY1)
        ))),
        "{parts:?}"
    );
    // The Inputs paragraph names them in its line of samples not read.
    let e = store.spoiled(("gpu.vram.dedicated", &dgpu, DAY1), Store::evaluate);
    assert!(
        inputs_line(&e, "samples not read, left out:")
            .contains("dedicated GPU memory during the AI sessions: 7200 s"),
        "{}",
        e.inputs
    );
}

/// X.nvme (items 249, 454): an NVMe thermal episode whose `disk.throttle.time` does not decode is not listed, so the rule
/// counts it by its length as an episode whose counters were not read (before, it was listed with the seconds of the
/// counters read: 0 s with the whole hour spoiled, "temperature only"); one whose `disk.temp` does not decode gives no
/// peak, and both are counted.
#[test]
fn an_nvme_episode_whose_counters_do_not_decode_is_not_listed() {
    let store = Store::build("points-nvme");
    let nvme = EntityKey::disk(NVME.0, NVME.1).expect("disk");
    let mut tags = Tags::EMPTY;
    tags.insert(Tag::NvmeThermal);
    let episode = EpisodeSummary {
        resource: ResourceRef::disk(NVME.0, Some(Media::Nvme)),
        start: ts(DAY1 + 14 * H),
        end: ts(DAY1 + 15 * H),
        sustained: true,
        tags,
        workload: None,
        top: Vec::new(),
    };
    let episodes = [episode];
    let throttle = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::workload_cmd::nvme_throttle(&view, &entries, &episodes).expect("read")
    };
    let temps = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::workload_cmd::nvme_temp_peaks(&view, &entries, &episodes).expect("read")
    };
    let (listed, not_read) = throttle(&store);
    assert!(
        matches!(listed.as_slice(), [(_, model, s)] if model == NVME.0 && *s == u64::try_from(H / STEP).unwrap_or(0)),
        "{listed:?}"
    );
    assert!(not_read.cause.is_none());
    let (listed, not_read) = store.spoiled(("disk.throttle.time", &nvme, DAY1), throttle);
    assert!(listed.is_empty(), "{listed:?}");
    assert!(
        not_read.seconds > 0
            && not_read
                .cause
                .is_some_and(|c| c.starts_with(&cause("disk.throttle.time", DAY1)))
    );
    assert_eq!(temps(&store).0, [(NVME.0.to_owned(), 70.0)]);
    let (peaks, not_read) = store.spoiled(("disk.temp", &nvme, DAY1), temps);
    assert!(peaks.is_empty(), "{peaks:?}");
    assert!(
        not_read.seconds > 0
            && not_read
                .cause
                .is_some_and(|c| c.starts_with(&cause("disk.temp", DAY1)))
    );
}

/// Compare: the means of a unit leave out the samples of a block that does not decode, and the side's "not checked" line
/// names them. Before, the mean was that of the other samples, and nothing said so.
#[test]
fn compare_names_the_unit_seconds_left_out_of_the_means() {
    let store = Store::build("points-compare");
    let pkg = EntityKey::cpu_package(0);
    let compare = |s: &Store| {
        crate::compare_cmd::compare(
            &s.view(),
            (ts(T0 + DAY), ts(T0 + 2 * DAY)),
            (ts(T0 + 2 * DAY), ts(END)),
            &crate::compare_cmd::Filter {
                workload: Some(Workload::Ai),
                label: None,
            },
            ("before", "after"),
            &crate::logging::null(),
        )
        .expect("compare")
    };
    let intact = compare(&store);
    assert!(
        !intact
            .not_checked
            .iter()
            .any(|l| l.contains("left out of their means")),
        "{:?}",
        intact.not_checked
    );
    let spoiled = store.spoiled(("cpu.tctl", &pkg, DAY1), compare);
    let line = format!(
        "the temperature or power samples of 7200 s of the units of before, not read ({}",
        cause("cpu.tctl", DAY1)
    );
    assert!(
        spoiled
            .not_checked
            .iter()
            .any(|l| l.starts_with(&line) && l.ends_with("left out of their means")),
        "{:?}",
        spoiled.not_checked
    );
}

/// `perfy-collector doctor`: the self-cost's latest value is not known when a block after the newest value read does
/// not decode (before, the value of the block before was taken for the latest), and the samples left out are named.
/// The report is taken at the third day's 04:30, so that its hour spans the blocks of 00:00 and 04:00.
#[test]
fn the_doctor_takes_no_older_self_cost_value_for_the_latest() {
    let store = Store::build("points-doctor");
    let sys = EntityKey::system();
    let at = ts(LAST + 1800);
    let gather = |s: &Store| crate::doctor::gather(&s.db, Vec::new(), at);
    let intact = gather(&store).self_cost.expect("self-cost");
    assert_eq!(intact.private_bytes, Some(40.0 * MIB));
    let report = store.spoiled(("self.mem.private", &sys, LAST), gather);
    let spoiled = report.self_cost.as_ref().expect("self-cost");
    assert_eq!(spoiled.private_bytes, None);
    assert_eq!(spoiled.working_set, intact.working_set);
    // The block's half hour of the report's hour, up to the report's time included.
    assert_eq!(spoiled.not_read.seconds, 1801);
    let text = crate::doctor::render(&report);
    assert!(
        text.contains(&format!(
            "not read: 1801 s of samples, left out ({}",
            cause("self.mem.private", LAST)
        )),
        "{text}"
    );
    // Review 530-tests-4: the CPU time and the relabel's busy time leave the samples of such a block out of their
    // means and name them too (one tick every 30 s: the half hour read before the block counts 60 samples).
    let cpu = store.spoiled(("self.cpu.time", &sys, LAST), gather);
    let c = cpu.self_cost.as_ref().expect("self-cost");
    assert_eq!(
        (
            c.cpu.map(|(_, _, n)| n),
            intact.cpu.map(|(_, _, n)| n),
            c.not_read.seconds
        ),
        (Some(60), Some(121), 1801)
    );
    assert!(
        crate::doctor::render(&cpu).contains(&cause("self.cpu.time", LAST)),
        "{}",
        crate::doctor::render(&cpu)
    );
    let relabel = store.spoiled(("self.relabel.busy", &sys, LAST), gather);
    let r = relabel.self_cost.as_ref().expect("self-cost");
    assert_eq!(r.not_read.seconds, 1801);
    assert!(
        crate::doctor::render(&relabel).contains(&cause("self.relabel.busy", LAST)),
        "{}",
        crate::doctor::render(&relabel)
    );
}

/// Review 530-correctness-1 (BC-977, BC-3443): the SoC voltage item over a store whose `cpu.voltage.soc` blocks do not
/// all decode. The store intact: 1.35 V at noon of the first day, never 10 s in a row (one tick every 30 s), back within
/// the limit over the last 24 h: information. The first day's block spoiled leaves only readings within the limit: the
/// item says that whether it went above is not known (before, no item at all, as for a voltage within the limit). The
/// newest block spoiled leaves the last day not known: whether 1.35 V stayed above the limit long enough is not known
/// (before, "a brief reading"). The Inputs line names the block (review 530-tests-4).
#[test]
fn the_soc_voltage_item_concludes_nothing_from_readings_that_do_not_decode() {
    let store = Store::build("points-soc-item");
    let pkg = EntityKey::cpu_package(0);
    let soc = |e: &Evaluation| e.day0.item(RuleId::D2, Check::SocVoltage).cloned();
    let intact = soc(&store.evaluate()).expect("an item");
    assert_eq!(intact.state, State::Ok, "{}", intact.summary);
    assert!(
        intact.summary.contains("Nothing to do"),
        "{}",
        intact.summary
    );
    let peak = store.spoiled(("cpu.voltage.soc", &pkg, T0), Store::evaluate);
    let item = soc(&peak).expect("an item");
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.summary.ends_with(
            "within the 1.30 V limit, but the readings of 24 h could not be read, so whether it went above the limit \
             is not known."
        ),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains(&cause("cpu.voltage.soc", T0))),
        "{:?}",
        item.missing
    );
    assert!(
        inputs_line(&peak, "SoC voltage over the last 30 days:").contains(&format!(
            "; 86400 s not read, left out ({}",
            cause("cpu.voltage.soc", T0)
        )),
        "{}",
        peak.inputs
    );
    let recent = store.spoiled(("cpu.voltage.soc", &pkg, LAST), Store::evaluate);
    let item = soc(&recent).expect("an item");
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.summary.contains(
            "whether it stayed above the limit that long in 2 separate minutes is not known"
        ) && !item.summary.contains("a brief reading"),
        "{}",
        item.summary
    );
}

/// Review 530-correctness-2 (BC-977, BC-3443): D14 on an Intel desktop whose PL1 is 4095.875 W (no effective limit) in
/// the newest block: advised on the store intact. With that block of `cpu.pl1.limit` spoiled, PL1 is not known, and
/// D14 does not check it (before item 530 the older PL1 of 125 W was taken; after its first fix, PL1 not read and PL2
/// within Intel's figure gave "nothing to change"). A block of the throttle mask changes nothing D14 concludes from the
/// limits and is named. The Inputs line names both (review 530-tests-4).
#[test]
fn d14_checks_no_limit_whose_newest_reading_does_not_decode() {
    let store = Store::build_as("points-d14", Profile::Intel);
    let pkg = EntityKey::cpu_package(0);
    let intact = store.evaluate();
    assert_eq!(day0(&intact, RuleId::D14).state, State::Advised);
    let pl1 = store.spoiled(("cpu.pl1.limit", &pkg, LAST), Store::evaluate);
    let d14 = day0(&pl1, RuleId::D14);
    assert_eq!(d14.state, State::InsufficientEvidence, "{}", d14.summary);
    assert!(
        d14.summary.contains(
            "but the newest reading of PL1 (the long-duration power limit) could not be read, so it is not checked."
        ) && !d14.summary.contains("nothing to change"),
        "{}",
        d14.summary
    );
    assert!(
        d14.missing
            .iter()
            .any(|m| m.contains(&cause("cpu.pl1.limit", LAST))),
        "{:?}",
        d14.missing
    );
    const LIMITS: &str = "Intel power limits over the last 7 days";
    assert!(
        inputs_line(&pl1, LIMITS).contains(&cause("cpu.pl1.limit", LAST)),
        "{}",
        pl1.inputs
    );
    let mask = store.spoiled(("cpu.throttle", &pkg, DAY1), Store::evaluate);
    let d14 = day0(&mask, RuleId::D14);
    assert_eq!(d14.state, State::Advised, "{}", d14.summary);
    assert!(
        d14.missing
            .iter()
            .any(|m| m.contains(&cause("cpu.throttle", DAY1))),
        "{:?}",
        d14.missing
    );
    assert!(
        inputs_line(&mask, LIMITS).contains(&format!(
            "read; 86400 s not read, left out ({}",
            cause("cpu.throttle", DAY1)
        )),
        "{}",
        mask.inputs
    );
}

/// Review 530-robustness-2 (BC-977, BC-3442): D13 on a hybrid laptop on the Power saver plan, on battery on the first
/// day and on AC power after (on AC power most of the time on the store intact). With the second day's `power.ac`
/// block spoiled, the seconds read are mostly on battery, but the day not read may all be on AC power: D13 does not
/// say that the laptop ran on battery most of the time (before, it did, and kept the Power saver plan as designed),
/// and names the block. The Inputs paragraph names it in its line of samples not read (review 530-tests-4).
#[test]
fn d13_takes_no_power_source_for_battery_from_readings_that_do_not_decode() {
    let store = Store::build_as("points-d13", Profile::Laptop);
    let sys = EntityKey::system();
    let intact = day0(&store.evaluate(), RuleId::D13).clone();
    assert_ne!(intact.state, State::NotApplicable, "{}", intact.summary);
    assert!(
        !intact.summary.contains("ran on battery most of the time"),
        "{}",
        intact.summary
    );
    let e = store.spoiled(("power.ac", &sys, DAY1), Store::evaluate);
    let d13 = day0(&e, RuleId::D13);
    assert!(
        !d13.summary.contains("ran on battery most of the time"),
        "{}",
        d13.summary
    );
    assert_eq!(d13.state, intact.state, "{}", d13.summary);
    assert!(
        d13.missing
            .iter()
            .any(|m| m.contains(&cause("power.ac", DAY1))),
        "{:?}",
        d13.missing
    );
    assert!(
        inputs_line(&e, "samples not read, left out:").contains(&format!(
            "power source over the last 7 days (4800 s on AC power and 14400 s on battery read): 86400 s ({}",
            cause("power.ac", DAY1)
        )),
        "{}",
        e.inputs
    );
}

/// Review 530-tests-6 (BC-3443): with every block of the integrated GPU's first 3D series spoiled, no second of its 3D
/// engine is known (the second series' samples are left out with them, BC-3404), so the reader passes no use: D12 says
/// that readings of their use could not be read, never that their use is not recorded yet, and the Inputs paragraph
/// names them (review 530-tests-4, the integrated GPU without data).
#[test]
fn d12_names_the_use_it_could_not_read_instead_of_no_use() {
    let store = Store::build("points-d12-none");
    let igpu = EntityKey::gpu(IGPU).expect("gpu");
    let spoils: Vec<(&str, &EntityKey, i64)> = store
        .blocks("gpu.util.3d", &igpu)
        .into_iter()
        .map(|b| ("gpu.util.3d", &igpu, b))
        .collect();
    assert_eq!(spoils.len(), 4, "{spoils:?}");
    let e = store.spoiled_all(&spoils, Store::evaluate);
    let d12 = day0(&e, RuleId::D12);
    assert_eq!(d12.state, State::InsufficientEvidence, "{}", d12.summary);
    assert!(
        d12.summary
            .contains("some readings of their use could not be read")
            && !d12.summary.contains("not recorded yet"),
        "{}",
        d12.summary
    );
    assert!(
        !e.inputs.contains("integrated GPU over the last 7 days:"),
        "{}",
        e.inputs
    );
    assert!(
        inputs_line(&e, "samples not read, left out:").contains(&format!(
            "integrated GPU use over the last 7 days: {} s ({}",
            2 * DAY + 8 * H,
            cause("gpu.util.3d", T0)
        )),
        "{}",
        e.inputs
    );
}

/// Review 530-tests-5: the reply carries at most 16 Inputs lines (`perfy_wire::advice::MAX_INPUTS`), the line of D16 to
/// D19 last. Item 530's inputs without a line of their own name what they could not read in one line, so that blocks
/// of the power source, of the AI sessions' GPU memory and of the integrated GPU's use that do not decode, together,
/// leave the reply's lines whole: before, each had its own line, and the last ones ("platform facts", D16 to D19 with
/// the blocks they could not read) were cut.
#[test]
fn the_inputs_lines_of_samples_not_read_leave_the_replys_last_line_in_place() {
    let store = Store::build("points-wire");
    let (sys, dgpu, igpu) = (
        EntityKey::system(),
        EntityKey::gpu(DGPU).expect("gpu"),
        EntityKey::gpu(IGPU).expect("gpu"),
    );
    let mut spoils: Vec<(&str, &EntityKey, i64)> = vec![
        ("power.ac", &sys, DAY1),
        ("gpu.vram.dedicated", &dgpu, DAY1),
    ];
    spoils.extend(
        store
            .blocks("gpu.util.3d", &igpu)
            .into_iter()
            .map(|b| ("gpu.util.3d", &igpu, b)),
    );
    let reply = |s: &Store| {
        let shared = std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
        crate::ipc::advice_wire::advice(&s.db, &shared, ts(END), None, None).expect("reply")
    };
    let intact = reply(&store);
    let spoiled = store.spoiled_all(&spoils, reply);
    let lines: Vec<&str> = spoiled.inputs.iter().map(|l| l.as_str()).collect();
    // The integrated GPU's line (its use read) gives way to the line of samples not read; before, the three inputs added
    // three lines, and the reply cut the last two.
    assert_eq!(lines.len(), intact.inputs.len(), "{lines:#?}");
    assert!(
        intact.inputs.iter().any(|l| l
            .as_str()
            .starts_with("integrated GPU over the last 7 days:")),
        "{:#?}",
        intact.inputs
    );
    assert!(
        lines.len() <= perfy_wire::advice::MAX_INPUTS
            && !lines.iter().any(|l| l.starts_with("... and ")),
        "{lines:#?}"
    );
    let not_read = lines
        .iter()
        .find(|l| l.starts_with("samples not read, left out:"))
        .expect("the line of samples not read");
    for part in [
        "integrated GPU use over the last 7 days",
        "power source over the last 7 days",
        "dedicated GPU memory during the AI sessions",
    ] {
        assert!(not_read.contains(part), "{part}: {not_read}");
    }
    assert!(
        lines.contains(&"platform facts: built in, as of 2026-10-03"),
        "{lines:#?}"
    );
    assert!(
        lines
            .last()
            .is_some_and(|l| l.starts_with(RuleId::D16.title())),
        "{lines:#?}"
    );
}

/// Review 530-correctness-5 (BC-3441): `perfy-collector query now` names a series whose newest block does not decode as
/// not read, never "no data" (the store has no open block: the collector stopped).
#[test]
fn query_now_names_a_series_whose_newest_block_does_not_decode() {
    let store = Store::build("points-query-now");
    let mem = EntityKey::memory();
    let now = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::query::render_now(&entries, &view).expect("now")
    };
    let row = |text: &str| {
        text.lines()
            .find(|l| l.contains(" mem.total "))
            .map(str::to_owned)
            .unwrap_or_default()
    };
    assert!(!row(&now(&store)).contains("no data"), "{}", now(&store));
    let text = store.spoiled(("mem.total", &mem, LAST), now);
    let spoiled = row(&text);
    assert!(
        spoiled.contains(&format!(
            "not read (the block of {} does not decode)",
            crate::format::utc(ts(LAST))
        )) && !spoiled.contains("no data"),
        "{text}"
    );
}

/// Review 530-correctness-4: the rules find the entry of a disk by its model as their inputs carry it, so the entry
/// keeps the model whole: one cut at 64 bytes, or with an escaped character, matched no disk, which was then judged as
/// fully read.
#[test]
fn the_rules_entries_keep_the_disk_model_whole() {
    let model = "Generic USB3.2 Bridge Enclosure Controller SATA III Disk ST4000VN008-2DR166";
    assert!(model.len() > 64);
    let mut series = crate::advice_reads::NotReadSeries::default();
    let span = crate::advice_reads::UnreadSpan {
        from: 0,
        to: 3_600_000_000,
        cause: "disk.crc_errors: the block of 1970-01-01T00:00:00Z does not decode (bad checksum)"
            .into(),
        quarantined: false,
        block: (0, 3_600_000_000),
        past_bound: false,
    };
    series.add("disk.crc_errors", model, std::slice::from_ref(&span));
    series.add("disk.critical_warning", "SSD\u{ad}MODEL", &[span]);
    let entries = series.entries();
    assert_eq!(
        entries
            .iter()
            .map(|n| n.entity.as_str())
            .collect::<Vec<_>>(),
        [model, "SSD\u{ad}MODEL"]
    );
}

/// A store with one SATA disk's `disk.crc_errors` read every hour over 40 days (from 2026-09-01 00:00 UTC to
/// [`HISTORY_NOW`]), in 4 h blocks, `value(t)` at each tick (s): readings older than D6's 30 days.
fn crc_history(name: &str, value: impl Fn(i64) -> f64) -> Store {
    let dir = TestDir::new(name);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data directory");
    let db = data.join(crate::datadir::DB_FILE);
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(FAST, "1s", 1_000_000).expect("group");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let mut d = metrics::desc("disk.crc_errors", hdd, "ata").expect("series");
    if d.kind == SeriesKind::Delta {
        d.counter_bits = Some(64);
    }
    let id = w
        .register_series(&d, FAST, ts(HISTORY_T0))
        .expect("register");
    let mut t = HISTORY_T0;
    while t < HISTORY_NOW {
        w.accept(&GroupFrame {
            group: FAST,
            tick: ts(t),
            samples: vec![(
                id,
                Sample {
                    value: Some(value(t)),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
        t += H;
    }
    w.stage().expect("stage");
    w.seal_due(ts(HISTORY_NOW)).expect("seal");
    w.stage().expect("stage");
    drop(w);
    Store { db, _dir: dir }
}

/// 2026-09-01 00:00 UTC, the first reading of [`crc_history`].
const HISTORY_T0: i64 = T0 - 32 * DAY;
/// The evaluation time of [`crc_history`]: 40 days later; D6's 30 days start on its tenth day.
const HISTORY_NOW: i64 = HISTORY_T0 + 40 * DAY;

/// D6 over the history store, the inputs and the D6 item.
fn d6_history(s: &Store) -> (String, Item) {
    let e = evaluate(&s.view(), ts(HISTORY_NOW)).expect("evaluate");
    let line = inputs_line(&e, "disks with health series:").to_owned();
    (line, day0(&e, RuleId::D6).clone())
}

/// Review 530-correctness-3 (BC-3404): a block of the link error count wholly before D6's 30 days, with readings read
/// after it before them, changes neither the rises of the window nor the latest value of a count that does not fall,
/// so D6 judges the count as on the store intact (before, it judged nothing as long as the block was kept, for good
/// with "Keep everything"); the Inputs line still names it. The oldest block spoiled makes the oldest reading read the
/// oldest D6 names. A block just before the window, with no reading read between it and the window, may hold the rise
/// that the window's first reading would otherwise make: D6 judges nothing then.
#[test]
fn d6_judges_a_count_whose_blocks_before_its_window_do_not_decode() {
    let store = crc_history("points-d6-history", |_| 5.0);
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let (_, intact) = d6_history(&store);
    let first = crate::format::utc(ts(HISTORY_T0));
    let first_day = first.get(..10).unwrap_or_default().to_owned();
    assert!(
        intact.summary.contains(&format!(
            "is 5, unchanged since the oldest reading Perfy keeps, on {first_day}"
        )),
        "{}",
        intact.summary
    );
    // A block of the fifth day, readings read after it before the window.
    let older = HISTORY_T0 + 5 * DAY;
    let (line, d6) = store.spoiled(("disk.crc_errors", &hdd, older), d6_history);
    assert_eq!(
        (d6.state, d6.summary.as_str()),
        (intact.state, intact.summary.as_str())
    );
    assert!(line.contains(&cause("disk.crc_errors", older)), "{line}");
    // The oldest block.
    let (_, d6) = store.spoiled(("disk.crc_errors", &hdd, HISTORY_T0), d6_history);
    assert_eq!(d6.state, intact.state, "{}", d6.summary);
    assert!(
        d6.summary.contains(&format!(
            "is 5, unchanged since the oldest reading Perfy could read, on {first_day}: these errors happened before \
             it (the older readings Perfy keeps could not be read)."
        )),
        "{}",
        d6.summary
    );
    assert!(
        d6.missing
            .iter()
            .any(|m| m.contains(&cause("disk.crc_errors", HISTORY_T0))),
        "{:?}",
        d6.missing
    );
    // The block that ends where the window starts.
    let before = HISTORY_NOW - 30 * DAY - 4 * H;
    let (_, d6) = store.spoiled(("disk.crc_errors", &hdd, before), d6_history);
    assert_eq!(d6.state, State::InsufficientEvidence, "{}", d6.summary);
    assert!(
        d6.summary
            .contains("has readings that could not be read, so whether it rose is not known"),
        "{}",
        d6.summary
    );
}

/// Review 530-correctness-3: a block before D6's window that may hold the count's last rise leaves the date of that
/// rise not known, so D6 gives none: the count rose at 22:00 on the sixth day, in the block of 20:00 to 24:00, and with
/// that block spoiled the first reading read with the new value is on the seventh day (before, that date was given).
#[test]
fn d6_dates_no_rise_that_a_block_which_does_not_decode_may_hold() {
    let rise = HISTORY_T0 + 5 * DAY + 22 * H;
    let store = crc_history("points-d6-rise", |t| if t < rise { 5.0 } else { 6.0 });
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let (_, intact) = d6_history(&store);
    let day = |t: i64| {
        crate::format::utc(ts(t))
            .get(..10)
            .unwrap_or_default()
            .to_owned()
    };
    assert!(
        intact.summary.contains(&format!(
            "is 6 and has not risen in the last 30 days; it last rose on {}.",
            day(rise)
        )),
        "{}",
        intact.summary
    );
    let block = HISTORY_T0 + 5 * DAY + 20 * H;
    let (_, d6) = store.spoiled(("disk.crc_errors", &hdd, block), d6_history);
    assert_eq!(d6.state, intact.state, "{}", d6.summary);
    assert!(
        d6.summary
            .contains("is 6 and has not risen in the last 30 days.")
            && !d6.summary.contains("it last rose on"),
        "{}",
        d6.summary
    );
}

// Item 529 (QUARANTINE-CHUNKS, BC-977): a chunk the daily job moved to quarantine reads as one that does not decode.
// Each reader of item 530 reads the store with the chunk of one of its series spoiled in place, then the same chunk
// moved to quarantine (`Store::quarantined_reads`), against the store intact: the two reads give the same result but
// for the causes, which say "does not decode and was moved to quarantine". Before, a moved chunk read as samples
// without a value: its seconds read as seconds without the series.

/// Whether the spoiled read of `reads` ([`Store::quarantined_reads`]) differs from the intact one, and whether the
/// quarantined read is the spoiled one.
fn read_as_spoiled((intact, spoiled, quarantined): &(String, String, String)) -> (bool, bool) {
    (spoiled != intact, quarantined == spoiled)
}

/// Item 529: D4 (the memory reads) reads a quarantined `mem.commit` chunk as one that does not decode.
#[test]
fn d4_reads_a_quarantined_commit_chunk_as_not_read() {
    let store = Store::build("points-529-d4");
    let reads =
        store.quarantined_reads(("mem.commit", &EntityKey::memory(), DAY1), Store::evaluate);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: the SoC voltage read (D2) names a quarantined newest chunk and knows no recent peak over it.
#[test]
fn the_soc_voltage_reads_a_quarantined_chunk_as_not_read() {
    let store = Store::build("points-529-soc");
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::soc_voltage(&view, &entries, ts(END)).expect("read")
    };
    let reads =
        store.quarantined_reads(("cpu.voltage.soc", &EntityKey::cpu_package(0), LAST), read);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: D6 judges no link error count with a quarantined chunk of its readings.
#[test]
fn d6_reads_a_quarantined_count_chunk_as_not_read() {
    let store = Store::build("points-529-d6");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let reads = store.quarantined_reads(("disk.crc_errors", &hdd, DAY1), Store::evaluate);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: the drive health read (D16) takes no older warning for the newest when the newest block was moved to
/// quarantine: `view.latest` reads such a block as holding no sample.
#[test]
fn d16_reads_a_quarantined_newest_warning_chunk_as_not_read() {
    let store = Store::build("points-529-d16");
    let nvme = EntityKey::disk(NVME.0, NVME.1).expect("disk");
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::drive_health(&view, &entries, ts(END)).expect("read")
    };
    let reads = store.quarantined_reads(("disk.critical_warning", &nvme, LAST), read);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: the power state read (D18) takes no older power mode for the newest over a quarantined chunk.
#[test]
fn d18_reads_a_quarantined_power_mode_chunk_as_not_read() {
    let store = Store::build("points-529-d18");
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        crate::advice_cmd::power_state(&view, &entries, ts(END)).expect("read")
    };
    let reads = store.quarantined_reads(
        ("power.effective_mode", &EntityKey::system(), T0 + 2 * DAY),
        read,
    );
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: D19 says nothing of a link whose newest speed chunk was moved to quarantine.
#[test]
fn d19_reads_a_quarantined_link_speed_chunk_as_not_read() {
    let store = Store::build("points-529-d19");
    let wired = EntityKey::net(WIRED).expect("net");
    let reads = store.quarantined_reads(("net.link.rx", &wired, LAST), Store::evaluate);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: D7 names no primary link when a traffic chunk was moved to quarantine.
#[test]
fn d7_reads_a_quarantined_traffic_chunk_as_not_read() {
    let store = Store::build("points-529-d7");
    let wired = EntityKey::net(WIRED).expect("net");
    let reads = store.quarantined_reads(("net.rx", &wired, LAST), Store::evaluate);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: the CPU telemetry (D12) leaves out and names the integrated GPU's use of a quarantined chunk.
#[test]
fn the_cpu_telemetry_reads_a_quarantined_chunk_as_not_read() {
    let store = Store::build("points-529-cpu");
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        let inventory = view.latest_inventory().expect("inventory");
        crate::advice_cpu::cpu_telemetry(&view, &entries, inventory.as_ref(), ts(END))
            .expect("read")
    };
    let igpu = EntityKey::gpu(IGPU).expect("gpu");
    let reads = store.quarantined_reads(("gpu.util.3d", &igpu, DAY1), read);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: D14 checks no limit whose newest reading lies in a quarantined chunk.
#[test]
fn d14_reads_a_quarantined_limit_chunk_as_not_read() {
    let store = Store::build_as("points-529-d14", Profile::Intel);
    let pkg = EntityKey::cpu_package(0);
    let reads = store.quarantined_reads(("cpu.pl1.limit", &pkg, LAST), Store::evaluate);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: D13 takes no power source for battery from a quarantined `power.ac` chunk.
#[test]
fn d13_reads_a_quarantined_power_source_chunk_as_not_read() {
    let store = Store::build_as("points-529-d13", Profile::Laptop);
    let reads = store.quarantined_reads(("power.ac", &EntityKey::system(), DAY1), Store::evaluate);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: the AI sessions' VRAM (H1-03) names the seconds of a quarantined chunk as not read.
#[test]
fn the_ai_sessions_vram_reads_a_quarantined_chunk_as_not_read() {
    let store = Store::build("points-529-ai-vram");
    let read = |s: &Store| {
        crate::workload_cmd::telemetry_read(
            &s.view(),
            ts(END),
            &crate::advice_cmd::StressHours::default(),
        )
        .expect("telemetry")
    };
    let dgpu = EntityKey::gpu(DGPU).expect("gpu");
    let reads = store.quarantined_reads(("gpu.vram.dedicated", &dgpu, DAY1), read);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: an NVMe thermal episode whose throttle counter chunk was moved to quarantine is not listed, and its
/// temperature peaks leave out a quarantined temperature chunk.
#[test]
fn an_nvme_episode_reads_quarantined_counter_chunks_as_not_read() {
    let store = Store::build("points-529-nvme");
    let nvme = EntityKey::disk(NVME.0, NVME.1).expect("disk");
    let mut tags = Tags::EMPTY;
    tags.insert(Tag::NvmeThermal);
    let episodes = [EpisodeSummary {
        resource: ResourceRef::disk(NVME.0, Some(Media::Nvme)),
        start: ts(DAY1 + 14 * H),
        end: ts(DAY1 + 15 * H),
        sustained: true,
        tags,
        workload: None,
        top: Vec::new(),
    }];
    let read = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        (
            crate::workload_cmd::nvme_throttle(&view, &entries, &episodes).expect("read"),
            crate::workload_cmd::nvme_temp_peaks(&view, &entries, &episodes).expect("read"),
        )
    };
    let got: Vec<(bool, bool)> = ["disk.throttle.time", "disk.temp"]
        .iter()
        .map(|m| read_as_spoiled(&store.quarantined_reads((m, &nvme, DAY1), read)))
        .collect();
    assert_eq!(got, [(true, true), (true, true)]);
}

/// Item 529: Compare leaves the seconds of a quarantined chunk out of a unit's means and names them.
#[test]
fn compare_reads_a_quarantined_chunk_as_not_read() {
    let store = Store::build("points-529-compare");
    let compare = |s: &Store| {
        crate::compare_cmd::compare(
            &s.view(),
            (ts(T0 + DAY), ts(T0 + 2 * DAY)),
            (ts(T0 + 2 * DAY), ts(END)),
            &crate::compare_cmd::Filter {
                workload: Some(Workload::Ai),
                label: None,
            },
            ("before", "after"),
            &crate::logging::null(),
        )
        .expect("compare")
    };
    let reads = store.quarantined_reads(("cpu.tctl", &EntityKey::cpu_package(0), DAY1), compare);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: the doctor takes no older self-cost value for the latest when the newest chunk was moved to quarantine.
#[test]
fn the_doctor_reads_a_quarantined_self_cost_chunk_as_not_read() {
    let store = Store::build("points-529-doctor");
    let at = ts(LAST + 1800);
    let read = |s: &Store| crate::doctor::gather(&s.db, Vec::new(), at).self_cost;
    let reads = store.quarantined_reads(("self.mem.private", &EntityKey::system(), LAST), read);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 529: `query now` names a series whose newest chunk was moved to quarantine as not read, never "no data" (the
/// note of the sealed rows that failed to decode counts only the rows still stored).
#[test]
fn query_now_names_a_series_whose_newest_chunk_was_moved_to_quarantine() {
    let store = Store::build("points-529-query-now");
    // The cells of the `mem.total` row (the table's widths follow its longest cell).
    let now = |s: &Store| {
        let view = s.view();
        let entries = view.series().expect("catalogue");
        let text = crate::query::render_now(&entries, &view).expect("now");
        text.lines()
            .find(|l| l.contains(" mem.total "))
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    };
    let reads = store.quarantined_reads(("mem.total", &EntityKey::memory(), LAST), now);
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

// Item 557 (ROLLUP-READERS, BC-977): the readers of envelopes (`StoreView::query_series`) take the stored rows the query
// could not decode (`QueryResult::corrupt`: a rollup row, or a block read for a day without one) as data not read.

/// The stored rollup rows of `metric` of `entity` for the UTC day that starts at `day` (s), every level: their last
/// byte flipped, checked to read as rows that do not decode. Returns what [`restore_rollups`] puts back.
fn spoil_rollups(db: &std::path::Path, e: &SeriesEntry, day: i64) -> Vec<(i64, Vec<u8>)> {
    let conn = open(db, Access::ReadWrite).expect("open");
    let rows: Vec<(i64, Vec<u8>)> = {
        let mut st = conn
            .prepare("SELECT id, data FROM rollup WHERE series = ?1 AND day = ?2 ORDER BY level")
            .expect("query");
        st.query_map((i64::from(e.id.0), day * 1_000_000), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("rows")
        .map(|r| r.expect("row"))
        .collect()
    };
    assert_eq!(
        rows.len(),
        2,
        "{} has a minute and an hour rollup of the day",
        e.metric
    );
    for (id, data) in &rows {
        let mut spoiled = data.clone();
        if let Some(last) = spoiled.last_mut() {
            *last ^= 0xFF;
        }
        conn.execute("UPDATE rollup SET data = ?1 WHERE id = ?2", (spoiled, id))
            .expect("spoil");
    }
    drop(conn);
    let r = StoreView::open(db)
        .expect("view")
        .query_series(e.id, ts(day), ts(day + DAY), 24)
        .expect("query");
    assert!(
        r.corrupt.iter().any(|c| c.ts == ts(day)),
        "the rollup of {} does not decode",
        e.metric
    );
    rows
}

/// Puts back the rows [`spoil_rollups`] spoiled.
fn restore_rollups(db: &std::path::Path, rows: Vec<(i64, Vec<u8>)>) {
    let conn = open(db, Access::ReadWrite).expect("open");
    for (id, data) in rows {
        let changed = conn
            .execute("UPDATE rollup SET data = ?1 WHERE id = ?2", (data, id))
            .expect("restore");
        assert_eq!(changed, 1, "restored");
    }
}

impl Store {
    /// `read` of the store with the rollups of `metric` of `entity` of the day `day` (s) spoiled, then put back.
    fn rollups_spoiled<T>(
        &self,
        (metric, entity, day): (&str, &EntityKey, i64),
        read: impl Fn(&Store) -> T,
    ) -> T {
        let saved = spoil_rollups(&self.db, &self.entry(metric, entity), day);
        let out = read(self);
        restore_rollups(&self.db, saved);
        out
    }
}

/// The start of the cause a reader names for the rollup of `metric` of the day that starts at `day` (s).
fn rollup_cause(metric: &str, day: i64) -> String {
    format!(
        "{metric}: the rollup of the day of {} does not decode",
        crate::format::utc(ts(day))
    )
}

/// The UTC date of the day that starts at `day` (s), as the Inputs paragraph writes it.
fn date_of(day: i64) -> String {
    perfy_analyze::advice::date::Date::of(ts(day)).to_string()
}

/// H1-01 (items 557 and 611): with the first day's `mem.commit` rollups spoiled, that day's memory peak is not known:
/// the day is left out, the other two days size the need, and the line of samples not read names the day and says the
/// need may be too low, the reply keeping its lines. Before item 557 the day read as a day without memory data; from
/// item 557 to item 611 no need was sized for the whole window.
#[test]
fn h1_01_leaves_out_the_day_whose_memory_rollup_does_not_decode() {
    let store = Store::build("rollups-h1-01");
    let read = |s: &Store| {
        crate::workload_cmd::telemetry_read(
            &s.view(),
            ts(END),
            &crate::advice_cmd::StressHours::default(),
        )
        .expect("telemetry")
    };
    let (intact, notes) = read(&store);
    assert_eq!(intact.memory_need.map(|p| p.n), Some(3));
    assert!(notes.minutes.not_read.cause.is_none());
    let mem = EntityKey::memory();
    let (spoiled, notes) = store.rollups_spoiled(("mem.commit", &mem, T0), read);
    assert_eq!(spoiled.memory_need.map(|p| p.n), Some(2));
    assert_eq!(notes.minutes.not_read.seconds, 86_400);
    assert_eq!(
        notes.minutes.days_left_out,
        [perfy_analyze::advice::date::Date::of(ts(T0))]
    );
    assert!(
        notes
            .minutes
            .not_read
            .cause
            .as_deref()
            .is_some_and(|c| c.starts_with(&rollup_cause("mem.commit", T0))),
        "{:?}",
        notes.minutes.not_read
    );
    // The reply's Inputs lines: the part joins the line of samples not read, and the last line stays.
    let reply = |s: &Store| {
        let shared = std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
        crate::ipc::advice_wire::advice(&s.db, &shared, ts(END), None, None).expect("reply")
    };
    let intact = reply(&store);
    let spoiled = store.rollups_spoiled(("mem.commit", &mem, T0), reply);
    let lines: Vec<&str> = spoiled.inputs.iter().map(|l| l.as_str()).collect();
    assert!(
        lines.len() <= intact.inputs.len().saturating_add(1)
            && lines.len() <= perfy_wire::advice::MAX_INPUTS
            && !lines.iter().any(|l| l.starts_with("... and ")),
        "{lines:#?}"
    );
    let part = format!(
        "daily memory peaks over the last 30 days: 86400 s, 1 day left out ({}), so the RAM need is sized from the \
         other days and may be too low if the peak fell on that day ({}",
        date_of(T0),
        rollup_cause("mem.commit", T0)
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("samples not read, left out:") && l.contains(&part)),
        "{part}\n{lines:#?}"
    );
    assert!(
        lines
            .last()
            .is_some_and(|l| l.starts_with(RuleId::D16.title())),
        "{lines:#?}"
    );
}

/// The doctor (item 557): with the second day's `self.cpu.time` rollups spoiled, the part of that day in the report's
/// 24 h is named as not read, not as a gap ("no data"), and the store's damage is a problem. The report is taken at
/// the third day's 04:30: its 24 h read the second day's minute rollups.
#[test]
fn the_doctor_names_a_rollup_that_does_not_decode_as_not_read_not_as_a_gap() {
    let store = Store::build("rollups-doctor");
    let at = ts(LAST + 1800);
    let gather = |s: &Store| crate::doctor::gather(&s.db, Vec::new(), at);
    let intact = gather(&store);
    assert_eq!(intact.gaps.1, 0, "{:?}", intact.gaps);
    assert_eq!(intact.gaps_not_read.1, 0);
    let sys = EntityKey::system();
    let report = store.rollups_spoiled(("self.cpu.time", &sys, DAY1), gather);
    assert_eq!(report.gaps.1, 0, "{:?}", report.gaps);
    let [u] = report.gaps_not_read.0.as_slice() else {
        panic!("one span not read: {:?}", report.gaps_not_read);
    };
    assert_eq!(
        (u.from, u.to),
        ((LAST + 1800 - DAY) * 1_000_000, (DAY1 + DAY) * 1_000_000)
    );
    let text = crate::doctor::render(&report);
    assert!(
        text.contains("  not read in the 1 s timeline (stored data that does not decode): 1\n")
            && text.contains(&rollup_cause("self.cpu.time", DAY1)),
        "{text}"
    );
    assert!(
        crate::doctor::problems(&report)
            .iter()
            .any(|p| p.starts_with(
                "store: 1 stored row(s) of the 1 s timeline in the last 24 h do not decode"
            )),
        "{:?}",
        crate::doctor::problems(&report)
    );
}

// Item 584 (ENVELOPE-MOVED-ROWS, BC-977): through an envelope, a raw row moved to quarantine reads as the same row left
// undecodable in place (`Store::quarantined_reads`): where the query reads raw data, its block is not read; on a
// rolled-up day, the stored rollup decides. Before, the readers of envelopes took no span from a moved row, so where
// the query read raw data its seconds read as time without data.

/// The doctor's gap parts and spans not read in its 24 h before `at` (s).
fn doctor_gaps(
    s: &Store,
    at: i64,
) -> (
    (Vec<perfy_store::event::GapPart>, usize),
    (Vec<crate::advice_reads::UnreadSpan>, usize),
) {
    let report = crate::doctor::gather(&s.db, Vec::new(), ts(at));
    (report.gaps, report.gaps_not_read)
}

/// H1-01's read of `s` at `now` (s): the number of daily peaks that size the RAM need, and the samples of its minutes
/// not read.
fn h1_01(s: &Store, now: i64) -> (Option<usize>, crate::advice_reads::UnreadSeconds) {
    let (telemetry, notes) = crate::workload_cmd::telemetry_read(
        &s.view(),
        ts(now),
        &crate::advice_cmd::StressHours::default(),
    )
    .expect("telemetry");
    (
        telemetry.memory_need.map(|p| p.n as usize),
        notes.minutes.not_read,
    )
}

/// Item 584: the doctor's 24 h end ten hours after the last sample, so it reads its 14 h of data from the raw tier: a
/// `self.cpu.time` chunk of the third day moved to quarantine reads as the chunk spoiled in place, a span not read.
#[test]
fn the_doctor_reads_a_quarantined_chunk_on_the_raw_tier_as_not_read() {
    let store = Store::build("points-584-doctor");
    let at = END + 10 * H;
    let sys = EntityKey::system();
    let e = store.entry("self.cpu.time", &sys);
    let last = e.last_ts.expect("last sample");
    let tier = store
        .view()
        .query_series(e.id, ts(at - DAY), last, 1440)
        .expect("query")
        .tier;
    assert_eq!(tier, perfy_store::query::Tier::Raw);
    let reads = store.quarantined_reads(("self.cpu.time", &sys, T0 + 2 * DAY), |s| {
        doctor_gaps(s, at)
    });
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 584: H1-01 reads the third day, which the daily job has not rolled up yet, from raw data on the minute tier: a
/// `mem.commit` chunk of it moved to quarantine reads as the chunk spoiled in place, so no RAM need is sized.
#[test]
fn h1_01_reads_a_quarantined_chunk_of_a_day_not_rolled_up_as_not_read() {
    let store = Store::build("points-584-h1-raw");
    let reads = store.quarantined_reads(("mem.commit", &EntityKey::memory(), T0 + 2 * DAY), |s| {
        h1_01(s, END)
    });
    assert_eq!(read_as_spoiled(&reads), (true, true), "{reads:#?}");
}

/// Item 584: on a rolled-up day, H1-01 reads the stored rollup, written before the chunk was moved and holding its
/// samples: the moved chunk changes nothing, as the chunk spoiled in place changes nothing.
#[test]
fn h1_01_reads_a_chunk_moved_after_its_days_rollup_from_the_rollup() {
    let store = Store::build("points-584-h1-rolled");
    let reads = store.quarantined_reads(("mem.commit", &EntityKey::memory(), DAY1), |s| {
        h1_01(s, END)
    });
    assert_eq!(read_as_spoiled(&reads), (false, true), "{reads:#?}");
}

/// Item 610 (BC-977): with the daily job's rollup mark at the second day's 10:00 (a damaged or edited store; the job
/// writes midnights), the minute tier still reads that whole day from its stored rollup, which starts before the mark:
/// the second day's chunk moved to quarantine changes nothing, as the chunk spoiled in place changes nothing. Before,
/// the envelope named the mark itself as the start of its raw data, and the moved chunk gave a span over the 14 h after
/// it, which the query had read from the rollup: H1-01 sized no RAM need.
#[test]
fn h1_01_reads_a_moved_chunk_of_the_day_that_holds_a_rollup_mark_off_midnight_from_the_rollup() {
    let store = Store::build("points-610-h1-mark");
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let marks = conn
        .execute(
            "UPDATE job_state SET done_until = ?1 WHERE name = ?2",
            ((DAY1 + 10 * H) * 1_000_000, perfy_store::jobs::ROLLUP_KEY),
        )
        .expect("rollup mark");
    assert_eq!(marks, 1, "the daily job's rollup mark");
    drop(conn);
    let reads = store.quarantined_reads(("mem.commit", &EntityKey::memory(), DAY1), |s| {
        h1_01(s, END)
    });
    assert_eq!(read_as_spoiled(&reads), (false, true), "{reads:#?}");
}

/// Review 584-tests-1: the third day's 00:00 `mem.commit` chunk spoiled in place, then the next day's daily job, which
/// rolls the day up without the chunk's 4 h and moves the chunk to quarantine; then the day's rollups spoiled too (one
/// span of the whole day). The moved chunk lies in a gap of the result, but the day's span already covers it: the
/// envelope of the day holds one span and H1-01 counts the day's 86400 s once. Without the check that a held span
/// covers a moved part, the chunk's 4 h were a second span of the envelope (measured: 2 spans; H1-01's seconds stay
/// 86400, but a reader that lists the spans, such as the doctor's spans not read, listed the 4 h a second time).
#[test]
fn h1_01_counts_a_chunk_moved_from_a_day_whose_rollup_does_not_decode_once() {
    let now = T0 + 3 * DAY + H;
    let mem = EntityKey::memory();
    let store = Store::build("points-584-h1-both");
    store.spoil("mem.commit", &mem, T0 + 2 * DAY);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.run_daily(ts(now), &JobPolicy::default())
        .expect("daily job");
    drop(w);
    let e = store.entry("mem.commit", &mem);
    let moved = store
        .view()
        .quarantined_blocks(e.group, e.id, ts(T0 + 2 * DAY), ts(T0 + 3 * DAY), 16)
        .expect("quarantine")
        .blocks
        .len();
    let (spans, seconds) = store.rollups_spoiled(("mem.commit", &mem, T0 + 2 * DAY), |s| {
        let (_, spans) = crate::advice_reads::query_known(
            &s.view(),
            &e,
            (ts(T0 + 2 * DAY), ts(T0 + 3 * DAY)),
            24,
        )
        .expect("query");
        (spans.len(), h1_01(s, now).1.seconds)
    });
    assert_eq!((moved, spans, seconds), (1, 1, 86_400));
}

/// Item 584: a `mem.commit` chunk of the third day spoiled in place, then the next day's daily job: its rollup step
/// meets the chunk, so the day's rollups leave its 4 h out, and the job moves the chunk to quarantine. H1-01 reads the
/// day from those rollups, whose buckets over the block hold no sample: the block is not read (14400 s, named as moved
/// to quarantine), and its day is left out of the RAM need (item 611): the other two days size it, where the same
/// store with the chunk intact sizes it from three.
#[test]
fn h1_01_reads_a_block_its_days_rollup_left_out_after_the_move_as_not_read() {
    let now = T0 + 3 * DAY + H;
    let mem = EntityKey::memory();
    let rolled = |store: &Store| {
        let conn = open(&store.db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        crate::analytics::tests::no_flush(&w);
        w.run_daily(ts(now), &JobPolicy::default())
            .expect("daily job");
        drop(w);
        h1_01(store, now)
    };
    let intact = rolled(&Store::build("points-584-after-intact"));
    let store = Store::build("points-584-after");
    store.spoil("mem.commit", &mem, T0 + 2 * DAY);
    let (need, not_read) = rolled(&store);
    let e = store.entry("mem.commit", &mem);
    let moved = store
        .view()
        .quarantined_blocks(e.group, e.id, ts(T0 + 2 * DAY), ts(LAST), 16)
        .expect("quarantine")
        .blocks;
    assert_eq!(
        (
            intact.0,
            moved.len(),
            need,
            not_read.seconds,
            not_read
                .cause
                .as_deref()
                .is_some_and(|c| c.contains("was moved to quarantine")),
        ),
        (Some(3), 1, Some(2), 4 * H as u64, true),
        "{not_read:?}"
    );
}

// Item 617 (MEMORY-NEED-SERIES, BC-3494): which raw rows moved to quarantine count for H1-01's RAM need. H1-01 reads
// `mem.commit` on every day of its 30 days, and `mem.total` and `mem.available` only on a day with `mem.commit`
// minutes, as per-minute envelopes; a moved row that reads as not read (item 584) on one of those reads leaves out its
// day, which the Inputs paragraph names, and the other days size the need (item 611, advisor.md §12.2b; from item 610
// to item 611 such a row withheld the need for the whole window). The third day lies on the raw tier, where the moved
// row's block reads as not read: each test moves one row of that day in a store of its own and reads the need.

/// What H1-01 reads from `store` at [`END`]: the number of daily peaks that size the RAM need, the seconds of its
/// minutes not read, and the days it left out.
fn h1_01_need(store: &Store) -> (Option<u32>, u64, Vec<String>) {
    let (telemetry, notes) = crate::workload_cmd::telemetry_read(
        &store.view(),
        ts(END),
        &crate::advice_cmd::StressHours::default(),
    )
    .expect("telemetry");
    let m = notes.minutes;
    (
        telemetry.memory_need.map(|p| p.n),
        m.not_read.seconds,
        m.days_left_out.iter().map(|d| d.to_string()).collect(),
    )
}

/// The third day's 00:00 block, the one the item 584 tests move a chunk of, lasts 4 h.
const THIRD_DAY_BLOCK_SECONDS: u64 = 4 * H as u64;

/// The need of a store whose memory rows are all intact: the peaks of its three days.
fn sized_from_three_days() -> (Option<u32>, u64, Vec<String>) {
    (Some(3), 0, Vec::new())
}

/// The need with the third day left out: the peaks of the other two days, the moved block's seconds, the day named.
fn third_day_left_out() -> (Option<u32>, u64, Vec<String>) {
    (
        Some(2),
        THIRD_DAY_BLOCK_SECONDS,
        vec![date_of(T0 + 2 * DAY)],
    )
}

/// A store whose memory rows are all intact sizes the need: the baseline of the tests of item 617.
#[test]
fn h1_01_sizes_the_ram_need_of_an_intact_store() {
    let store = Store::build("points-617-intact");
    assert_eq!(h1_01_need(&store), sized_from_three_days());
}

/// Items 617 and 611: a `mem.commit` chunk moved to quarantine leaves out its day.
#[test]
fn h1_01_leaves_out_the_day_of_a_moved_commit_chunk() {
    let store = Store::build("points-617-commit");
    store.quarantine_chunk("mem.commit", &EntityKey::memory(), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), third_day_left_out());
}

/// Items 617 and 611: a `mem.total` chunk of a day that holds `mem.commit` minutes, moved to quarantine, leaves out its
/// day.
#[test]
fn h1_01_leaves_out_the_day_of_a_moved_total_chunk_of_a_day_with_commit_minutes() {
    let store = Store::build("points-617-total");
    store.quarantine_chunk("mem.total", &EntityKey::memory(), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), third_day_left_out());
}

/// Items 617 and 611: a `mem.available` chunk of a day that holds `mem.commit` minutes, moved to quarantine, leaves out
/// its day.
#[test]
fn h1_01_leaves_out_the_day_of_a_moved_available_chunk_of_a_day_with_commit_minutes() {
    let store = Store::build("points-617-available");
    store.quarantine_chunk("mem.available", &EntityKey::memory(), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), third_day_left_out());
}

/// Item 617: a `mem.commit.limit` chunk moved to quarantine leaves out nothing: H1-01 does not read that series.
#[test]
fn h1_01_sizes_the_need_with_a_moved_commit_limit_chunk() {
    let store = Store::build("points-617-limit");
    store.quarantine_chunk("mem.commit.limit", &EntityKey::memory(), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), sized_from_three_days());
}

/// Item 617: a `mem.pagefile.usage` chunk moved to quarantine leaves out nothing: H1-01 does not read that series.
#[test]
fn h1_01_sizes_the_need_with_a_moved_pagefile_usage_chunk() {
    let store = Store::build("points-617-pagefile");
    store.quarantine_chunk("mem.pagefile.usage", &EntityKey::memory(), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), sized_from_three_days());
}

/// The store `name` with the third day's `mem.commit` chunks deleted, so that day reads no commit minute.
fn without_third_day_commit(name: &str) -> Store {
    let store = Store::build(name);
    let commit = store.entry("mem.commit", &EntityKey::memory());
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    let deleted = conn
        .execute(
            "DELETE FROM raw_chunk WHERE series = ?1 AND block_start >= ?2",
            (i64::from(commit.id.0), (T0 + 2 * DAY) * 1_000_000),
        )
        .expect("delete");
    drop(conn);
    assert_eq!(deleted, 2, "the third day's two sealed commit chunks");
    store
}

/// Item 617: a `mem.total` chunk of a day without `mem.commit` minutes, moved to quarantine, leaves out nothing: H1-01
/// reads `mem.total` only on a day that has such minutes. The third day's `mem.commit` chunks are deleted, so that day
/// reads no commit minute, and the need is sized from the other two days.
#[test]
fn h1_01_sizes_the_need_with_a_moved_total_chunk_of_a_day_without_commit_minutes() {
    let store = without_third_day_commit("points-617-total-no-commit");
    let two_days = (Some(2), 0, Vec::new());
    assert_eq!(h1_01_need(&store), two_days, "without the move");
    store.quarantine_chunk("mem.total", &EntityKey::memory(), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), two_days);
}

/// Items 617 and 611: the memory group's ticks row of the third day, moved to quarantine, leaves out its day: the read
/// of `mem.commit` lists the group's moved ticks rows too, whichever series' data the row held.
#[test]
fn h1_01_leaves_out_the_day_of_a_moved_ticks_row_of_the_memory_group() {
    let store = Store::build("points-617-ticks");
    store.quarantine_ticks(FAST, ("mem.commit", &EntityKey::memory()), T0 + 2 * DAY);
    assert_eq!(h1_01_need(&store), third_day_left_out());
}

/// Item 617: a ticks row of another sample group (the label group's) moved to quarantine leaves out nothing: only the
/// memory group's rows are listed for the memory series.
#[test]
fn h1_01_sizes_the_need_with_a_moved_ticks_row_of_another_group() {
    let store = Store::build("points-617-ticks-label");
    store.quarantine_ticks(
        LABEL_GROUP.id,
        ("label.state", &EntityKey::system()),
        T0 + 2 * DAY,
    );
    assert_eq!(h1_01_need(&store), sized_from_three_days());
}

/// Item 617: the memory group's ticks row of a rolled-up day, moved to quarantine, leaves out nothing: the day reads its
/// stored rollup, written while the row decoded, as it does for a moved chunk of that day (item 584's test of the chunk).
/// So a moved ticks row counts where its block is read from raw data, or where the rollup of its day holds no sample
/// over the block, not on any day.
#[test]
fn h1_01_sizes_the_need_with_a_moved_ticks_row_of_a_rolled_up_day() {
    let store = Store::build("points-617-ticks-rolled");
    store.quarantine_ticks(FAST, ("mem.commit", &EntityKey::memory()), DAY1);
    assert_eq!(h1_01_need(&store), sized_from_three_days());
}

/// Item 611 (BC-3494): a `mem.commit` chunk of the third day moved to quarantine gives the peaks of the other two days,
/// the same as a store without the third day's memory data, and the line of samples not read names the day, its
/// seconds and the moved block, and says that the need may be too low. From item 610 to item 611 no need was sized.
#[test]
fn h1_01_sizes_the_need_from_the_other_days_and_names_the_day_of_a_moved_commit_chunk() {
    let read = |s: &Store| {
        crate::workload_cmd::telemetry_read(
            &s.view(),
            ts(END),
            &crate::advice_cmd::StressHours::default(),
        )
        .expect("telemetry")
    };
    let (two_days, _) = read(&without_third_day_commit("points-611-two-days"));
    let store = Store::build("points-611-moved");
    store.quarantine_chunk("mem.commit", &EntityKey::memory(), T0 + 2 * DAY);
    let (moved, notes) = read(&store);
    let parts = crate::workload_cmd::not_read_parts(&notes);
    let named = format!(
        "daily memory peaks over the last 30 days: {THIRD_DAY_BLOCK_SECONDS} s, 1 day left out ({}), so the RAM need \
         is sized from the other days and may be too low if the peak fell on that day (mem.commit: ",
        date_of(T0 + 2 * DAY)
    );
    assert_eq!(
        (
            moved.memory_need,
            parts
                .iter()
                .any(|p| p.starts_with(&named) && p.contains("was moved to quarantine")),
        ),
        (two_days.memory_need, true),
        "{parts:#?}"
    );
}

/// Item 611: with every day that holds memory data left out (the first two days' `mem.commit` rollups spoiled, a
/// `mem.commit` chunk of the third day moved to quarantine), no need is sized, and the line names the three days.
#[test]
fn h1_01_sizes_no_need_when_every_day_is_left_out() {
    let store = Store::build("points-611-every-day");
    let mem = EntityKey::memory();
    store.quarantine_chunk("mem.commit", &mem, T0 + 2 * DAY);
    let (telemetry, notes) = store.rollups_spoiled(("mem.commit", &mem, T0), |s| {
        s.rollups_spoiled(("mem.commit", &mem, DAY1), |s| {
            crate::workload_cmd::telemetry_read(
                &s.view(),
                ts(END),
                &crate::advice_cmd::StressHours::default(),
            )
            .expect("telemetry")
        })
    });
    let parts = crate::workload_cmd::not_read_parts(&notes);
    let named = format!(
        "daily memory peaks over the last 30 days: {} s, 3 days left out ({}, {} and {}), so the RAM need is not \
         sized (",
        2 * DAY as u64 + THIRD_DAY_BLOCK_SECONDS,
        date_of(T0),
        date_of(DAY1),
        date_of(T0 + 2 * DAY)
    );
    assert_eq!(
        (
            telemetry.memory_need,
            parts.iter().any(|p| p.starts_with(&named))
        ),
        (None, true),
        "{named}\n{parts:#?}"
    );
}

/// Item 611 (review 611-tests-1): with two days left out (the first day's `mem.commit` rollups spoiled, a `mem.commit`
/// chunk of the third day moved to quarantine), the second day sizes the need, and the line names both days and says
/// that the need may be too low if the peak fell on those days.
#[test]
fn h1_01_names_the_two_days_left_out_of_a_need_sized_from_the_other_day() {
    let store = Store::build("points-611-two-left-out");
    let mem = EntityKey::memory();
    store.quarantine_chunk("mem.commit", &mem, T0 + 2 * DAY);
    let (telemetry, notes) = store.rollups_spoiled(("mem.commit", &mem, T0), |s| {
        crate::workload_cmd::telemetry_read(
            &s.view(),
            ts(END),
            &crate::advice_cmd::StressHours::default(),
        )
        .expect("telemetry")
    });
    let parts = crate::workload_cmd::not_read_parts(&notes);
    let named = format!(
        "daily memory peaks over the last 30 days: {} s, 2 days left out ({} and {}), so the RAM need is sized from \
         the other days and may be too low if the peak fell on those days (",
        DAY as u64 + THIRD_DAY_BLOCK_SECONDS,
        date_of(T0),
        date_of(T0 + 2 * DAY)
    );
    assert_eq!(
        (
            telemetry.memory_need.map(|p| p.n),
            parts.iter().any(|p| p.starts_with(&named))
        ),
        (Some(1), true),
        "{named}\n{parts:#?}"
    );
}

/// Item 611 (review 611-correctness-2): when the need is not sized for another reason (here no process row read, so
/// no peak minute is checked for a stress tool), the line of samples not read names the day left out but does not
/// give it as the cause; the line of the peaks not checked does. Before the review fix the part ended "so the RAM need
/// is not sized" although the other two days could have sized it.
#[test]
fn h1_01_does_not_blame_the_day_left_out_for_a_need_not_checked_for_a_stress_tool() {
    let store = Store::build("points-611-not-checked");
    store.quarantine_chunk("mem.commit", &EntityKey::memory(), T0 + 2 * DAY);
    let (telemetry, notes) = crate::workload_cmd::telemetry_read(
        &store.view(),
        ts(END),
        &crate::advice_cmd::StressHours::with_budget(0),
    )
    .expect("telemetry");
    let parts = crate::workload_cmd::not_read_parts(&notes);
    let named = format!(
        "daily memory peaks over the last 30 days: {THIRD_DAY_BLOCK_SECONDS} s, 1 day left out ({}) (mem.commit: ",
        date_of(T0 + 2 * DAY)
    );
    assert_eq!(
        (
            telemetry.memory_need.map(|p| p.n),
            notes.minutes.days_not_checked,
            parts.iter().any(|p| p.starts_with(&named)),
            parts.iter().any(|p| p.contains("not sized")),
            // Review 611-tests-3: nor does X.memory's own evidence, which names only the days that decide the need.
            telemetry.memory_need_days_left_out.is_empty(),
        ),
        (None, 2, true, false, true),
        "{named}\n{parts:#?}"
    );
}

/// Item 611 (review 611-robustness-1, BC-820): D4 states in its own evidence, next to its typical peak, the seconds
/// above a day's peak whose process rows did not read, since the Inputs line of the stress tools that names them is an
/// optional line, which the reply's cap of Inputs lines cuts first. The process rows of the first day's block from
/// 20:00 do not read (an injected fault): its 240 ticks at 38 GiB (20:00 to 22:00, one every 30 s) are no peak
/// candidates, and that day's peak falls to 16 GiB. Before, only that Inputs line named them.
#[test]
fn d4_states_the_peak_seconds_whose_process_rows_did_not_read() {
    let store = Store::build("points-611-d4-peak-unread");
    let e = crate::advice_cmd::evaluate_bounded(
        &store.view(),
        ts(END),
        None,
        &crate::advice_cmd::StressHours::default().failing_at((T0 + 20 * H).div_euclid(H)),
    )
    .expect("advice");
    let d4 = crate::ipc::advice_wire::day0_item(day0(&e, RuleId::D4));
    let evidence: Vec<&str> = d4.evidence.iter().map(|l| l.value.as_str()).collect();
    assert!(
        evidence.contains(
            &"daily commit peaks: 240 of the days' highest seconds left out because their process rows could not \
              be read to tell whether a stress tool ran, so the typical peak may be too low"
        ),
        "{evidence:#?}"
    );
}

/// A store with one SATA disk's `disk.reallocated` read every hour over 40 days (from [`HISTORY_T0`] to
/// [`HISTORY_NOW`]): 5 on the first day, 8 from the second on; the daily job ran, so the days are rolled up.
fn reallocated_history(name: &str) -> Store {
    reallocated_history_with(name, HISTORY_T0 + DAY, true)
}

/// [`reallocated_history`] with 5 before `five_until` (s) and 8 from there on, rolled up by the daily job when `daily`
/// (else in raw 4 h blocks).
fn reallocated_history_with(name: &str, five_until: i64, daily: bool) -> Store {
    let dir = TestDir::new(name);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data directory");
    let db = data.join(crate::datadir::DB_FILE);
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(FAST, "1s", 1_000_000).expect("group");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let mut d = metrics::desc("disk.reallocated", hdd, "ata").expect("series");
    if d.kind == SeriesKind::Delta {
        d.counter_bits = Some(64);
    }
    let id = w
        .register_series(&d, FAST, ts(HISTORY_T0))
        .expect("register");
    let mut t = HISTORY_T0;
    while t < HISTORY_NOW {
        w.accept(&GroupFrame {
            group: FAST,
            tick: ts(t),
            samples: vec![(
                id,
                Sample {
                    value: Some(if t < five_until { 5.0 } else { 8.0 }),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
        t += H;
    }
    w.stage().expect("stage");
    if daily {
        w.run_daily(ts(HISTORY_NOW), &JobPolicy::default())
            .expect("daily job");
    }
    w.seal_due(ts(HISTORY_NOW)).expect("seal");
    w.stage().expect("stage");
    drop(w);
    Store { db, _dir: dir }
}

/// D16 (item 557): the count's readings before its 30 days are one envelope. With the first day's rollups spoiled, the
/// oldest kept reading (5) is not read, and the first reading read (8) equals the newest: D16 does not say that the
/// count is unchanged since the oldest reading Perfy keeps, and names the series as not read. Item 557 said so before
/// (it said "is 8, unchanged since the oldest reading Perfy keeps", while the oldest was 5). Review 557-correctness-1:
/// as readings read lie between that day and the window, the count is judged over its window, unchanged since the
/// oldest reading Perfy could read (the second day); before, the drive was not judged for as long as its first kept
/// day stayed in the store. A day between readings read changes nothing D16 reads: it is named in the Inputs line
/// only. The last day before the window may hold a higher value than those read, so a count with it not read is not
/// judged.
#[test]
fn d16_says_nothing_unchanged_from_a_rollup_before_its_window_that_does_not_decode() {
    let store = reallocated_history("rollups-d16");
    let d16 = |s: &Store| {
        let e = evaluate(&s.view(), ts(HISTORY_NOW)).expect("evaluate");
        let line = inputs_line(&e, RuleId::D16.title()).to_owned();
        (line, day0(&e, RuleId::D16).clone())
    };
    let (_, intact) = d16(&store);
    assert!(
        intact.summary.contains("is 8 and has not risen"),
        "{}",
        intact.summary
    );
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let (line, item) = store.rollups_spoiled(("disk.reallocated", &hdd, HISTORY_T0), d16);
    assert!(
        !item
            .summary
            .contains("unchanged since the oldest reading Perfy keeps"),
        "{}",
        item.summary
    );
    assert!(
        item.summary.contains(&format!(
            "is 8, unchanged since the oldest reading Perfy could read, on {} (the older readings Perfy keeps could \
             not be read).",
            perfy_analyze::advice::date::Date::of(ts(HISTORY_T0 + DAY))
        )),
        "{}",
        item.summary
    );
    assert!(!item.summary.contains("not judged"), "{}", item.summary);
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains(&rollup_cause("disk.reallocated", HISTORY_T0))),
        "{:?}",
        item.missing
    );
    assert!(
        line.contains("86400 s not read, left out")
            && line.contains(&rollup_cause("disk.reallocated", HISTORY_T0)),
        "{line}"
    );
    // A day between readings read, before the window: named only.
    let (line, item) = store.rollups_spoiled(("disk.reallocated", &hdd, HISTORY_T0 + 5 * DAY), d16);
    assert_eq!(item.summary, intact.summary);
    assert!(item.missing.is_empty(), "{:?}", item.missing);
    assert!(
        line.contains(&rollup_cause("disk.reallocated", HISTORY_T0 + 5 * DAY)),
        "{line}"
    );
    // The last day before the window: no reading read after it before the window, so it may hold a higher value.
    let last = HISTORY_NOW - perfy_analyze::advice::health::D16_RISE_DAYS * DAY - DAY;
    let (_, item) = store.rollups_spoiled(("disk.reallocated", &hdd, last), d16);
    assert!(!item.summary.contains("has not risen"), "{}", item.summary);
    assert!(
        item.summary
            .contains("could not all be read, so it is not judged"),
        "{}",
        item.summary
    );
}

/// Item 587 (BC-3619): a store with one SATA disk's `disk.reallocated` read every hour, 5 at the last hour of the day
/// [`HISTORY_T0`], none on the next day, then 8 every hour from the day after up to [`GAP_NOW`]. D16's envelope before
/// its window spans 60 h from the first reading, in two columns of 30 h: the first one holds the first reading, the
/// whole next day and the first 5 h of the third day.
fn reallocated_gap_history(name: &str) -> Store {
    let dir = TestDir::new(name);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data directory");
    let db = data.join(crate::datadir::DB_FILE);
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(FAST, "1s", 1_000_000).expect("group");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let mut d = metrics::desc("disk.reallocated", hdd, "ata").expect("series");
    if d.kind == SeriesKind::Delta {
        d.counter_bits = Some(64);
    }
    let first = HISTORY_T0 + 23 * H;
    let id = w.register_series(&d, FAST, ts(first)).expect("register");
    let ticks = std::iter::once(first).chain((HISTORY_T0 + 2 * DAY..GAP_NOW).step_by(H as usize));
    for t in ticks {
        w.accept(&GroupFrame {
            group: FAST,
            tick: ts(t),
            samples: vec![(
                id,
                Sample {
                    value: Some(if t < HISTORY_T0 + DAY { 5.0 } else { 8.0 }),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    w.run_daily(ts(GAP_NOW), &JobPolicy::default())
        .expect("daily job");
    w.seal_due(ts(GAP_NOW)).expect("seal");
    w.stage().expect("stage");
    drop(w);
    Store { db, _dir: dir }
}

/// The evaluation time of [`reallocated_gap_history`]: D16's window starts 60 h after its first reading.
const GAP_NOW: i64 =
    HISTORY_T0 + 23 * H + 60 * H + perfy_analyze::advice::health::D16_RISE_DAYS * DAY;

/// Item 587 (BC-3619): with the first day's rollups spoiled, D16 dates "the oldest reading Perfy could read" by the
/// first day that holds a reading read, the third day, though the first column read of its envelope starts the day
/// before, which holds no data. Before, the date was the second day, the first day start in that column.
#[test]
fn d16_dates_the_oldest_reading_it_could_read_by_the_first_day_holding_one() {
    let store = reallocated_gap_history("rollups-d16-gap");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let item = store.rollups_spoiled(("disk.reallocated", &hdd, HISTORY_T0), |s| {
        let e = evaluate(&s.view(), ts(GAP_NOW)).expect("evaluate");
        day0(&e, RuleId::D16).clone()
    });
    assert!(
        item.summary.contains(&format!(
            "is 8, unchanged since the oldest reading Perfy could read, on {} (the older readings Perfy keeps could \
             not be read).",
            perfy_analyze::advice::date::Date::of(ts(HISTORY_T0 + 2 * DAY))
        )),
        "{}",
        item.summary
    );
}

/// Review 587-tests-1 (BC-3619): with the days before D16's window in raw 4 h blocks (no daily job) and the first block
/// (00:00-04:00 of the first day, the readings of 5) spoiled, the oldest reading Perfy could read is the first day's
/// 04:00 reading, read before the next midnight, so D16 dates it by the first day. Dated by the next midnight, the date
/// would be a day late (the second day).
#[test]
fn d16_dates_the_oldest_reading_it_could_read_by_the_day_a_span_ends_in() {
    let store = reallocated_history_with("raw-d16-oldest", HISTORY_T0 + 4 * H, false);
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let item = store.spoiled(("disk.reallocated", &hdd, HISTORY_T0), |s| {
        let e = evaluate(&s.view(), ts(HISTORY_NOW)).expect("evaluate");
        day0(&e, RuleId::D16).clone()
    });
    assert!(
        item.summary.contains(&format!(
            "is 8, unchanged since the oldest reading Perfy could read, on {} (the older readings Perfy keeps could \
             not be read).",
            perfy_analyze::advice::date::Date::of(ts(HISTORY_T0))
        )),
        "{}",
        item.summary
    );
}

/// BOUND (BC-975, review 557-robustness-1): D16's envelope before its window is one query, and whether a stored row
/// that does not decode has readings read on each side of it is decided from that envelope's day columns: with every
/// day's rollups but the first and the last before the window spoiled, no further query is made. Before, each such day
/// made two queries over the kept history (16 here).
#[test]
fn d16_reads_many_rollups_before_its_window_that_do_not_decode_in_bounded_time() {
    let store = reallocated_history("rollups-d16-many");
    let hdd = EntityKey::disk(HDD.0, HDD.1).expect("disk");
    let e = store.entry("disk.reallocated", &hdd);
    let intact = evaluate(&store.view(), ts(HISTORY_NOW)).expect("evaluate");
    let saved: Vec<_> = (1..9)
        .map(|n| spoil_rollups(&store.db, &e, HISTORY_T0 + n * DAY))
        .collect();
    crate::advice_cmd::HEALTH_SPAN_CHECKS.set(0);
    let spoiled = evaluate(&store.view(), ts(HISTORY_NOW)).expect("evaluate");
    let checks = crate::advice_cmd::HEALTH_SPAN_CHECKS.get();
    for s in saved {
        restore_rollups(&store.db, s);
    }
    // Every spoiled day lies between readings read: D16 reads what it read intact.
    assert_eq!(
        day0(&spoiled, RuleId::D16).summary,
        day0(&intact, RuleId::D16).summary
    );
    assert_eq!(checks, 0, "queries beyond the envelope");
}

/// Item 558 (BC-3443): each optional read that fails whole passes the rules an entry of readings that could not be read
/// (no seconds, no entity), so that D11, D12, D14, D16, D17 and D18 do not read the empty input the error leaves as
/// "not stored" or "not recorded"; a read that did not fail passes none.
#[test]
fn a_read_that_failed_whole_is_named_to_the_rules() {
    use crate::advice_cmd::{ReadErrors, read_errors};
    assert_eq!(read_errors(ReadErrors::default()), Vec::new());
    let e = "read: disk I/O error".to_owned();
    fn one(errors: ReadErrors<'_>) -> Vec<String> {
        read_errors(errors)
            .into_iter()
            .map(|n| {
                assert_eq!((n.seconds, n.entity.as_str(), n.oldest), (0, "", false));
                assert_eq!(n.cause, "read: disk I/O error");
                n.metric
            })
            .collect()
    }
    let with = Some(&e);
    assert_eq!(
        one(ReadErrors {
            health: with,
            ..ReadErrors::default()
        }),
        ["disk.health"]
    );
    assert_eq!(
        one(ReadErrors {
            power: with,
            ..ReadErrors::default()
        }),
        ["power.state"]
    );
    assert_eq!(
        one(ReadErrors {
            free: with,
            ..ReadErrors::default()
        }),
        ["disk.free"]
    );
    assert_eq!(
        one(ReadErrors {
            drives: with,
            ..ReadErrors::default()
        }),
        ["disk.fill", "disk.write.bytes"]
    );
    // Review 558-correctness-1: D12's entry for its own reader, D14's for its own.
    assert_eq!(
        one(ReadErrors {
            igpu: with,
            ..ReadErrors::default()
        }),
        ["gpu.util.3d"]
    );
    assert_eq!(
        one(ReadErrors {
            limits: with,
            ..ReadErrors::default()
        }),
        [
            "cpu.pl1.limit",
            "cpu.pl2.limit",
            "cpu.pl1.time",
            "cpu.throttle"
        ]
    );
    assert_eq!(
        one(ReadErrors {
            log: with,
            ..ReadErrors::default()
        }),
        ["system.log"]
    );
}

/// Review 558-tests-1 (BC-3443, BC-3549): each optional read of the evaluation that fails whole (the fault battery's
/// injected error, `advice_cmd::FAILING_READS`) reaches its rule through `evaluate`: the rule names the error among
/// its missing inputs and says that the readings could not be read, never that they are not stored or not recorded,
/// and the Inputs paragraph names the error. Before, only `read_errors` and the rules were tested apart, so deleting
/// the evaluation's wiring of an error failed no test.
#[test]
fn each_optional_read_that_fails_reaches_its_rule_through_the_evaluation() {
    let store = Store::build_as("points-read-errors", Profile::Intel);
    // Each read, its rule, and what the rule said of the empty input a read error left before item 558 (D11 and D17,
    // which need the drives in the inventory: `advice_drive_tests`).
    let cases = [
        ("drive_health", RuleId::D16, "are stored"),
        ("power_state", RuleId::D18, "Energy saver are not recorded"),
        ("igpu_use", RuleId::D12, "not recorded yet"),
        ("power_limits", RuleId::D14, "recorded none"),
        ("system_log", RuleId::D15, "has not been read yet"),
    ];
    for (read, rule, never) in cases {
        crate::advice_cmd::FAILING_READS.set(vec![read]);
        let e = store.evaluate();
        crate::advice_cmd::FAILING_READS.set(Vec::new());
        let item = day0(&e, rule);
        let error = format!("{read}: injected read error");
        assert!(
            item.missing.iter().any(|m| m.contains(&error)),
            "{read}: {:?}",
            item.missing
        );
        assert!(
            item.summary.contains("could not be read") && !item.summary.contains(never),
            "{read}: {}",
            item.summary
        );
        assert!(e.inputs.contains(&error), "{read}: {}", e.inputs);
    }
}

/// Item 558: the reads that failed whole and the rules' texts together: with D16's, D18's and D17's entries from the
/// collector, the day-0 items say that the readings could not be read.
#[test]
fn the_rules_say_that_the_readings_of_a_failed_read_could_not_be_read() {
    use crate::advice_cmd::{ReadErrors, read_errors};
    use perfy_analyze::advice::inputs::Telemetry;
    let e = "read: disk I/O error".to_owned();
    let t = Telemetry {
        not_read: read_errors(ReadErrors {
            health: Some(&e),
            power: Some(&e),
            free: Some(&e),
            drives: Some(&e),
            igpu: Some(&e),
            limits: Some(&e),
            log: Some(&e),
        }),
        ..Telemetry::default()
    };
    let d16 = perfy_analyze::advice::health::d16(perfy_analyze::advice::rules::Inv(None), &t);
    assert!(d16.summary.contains("could not be read"), "{}", d16.summary);
    assert!(!d16.summary.contains("stored"), "{}", d16.summary);
    let d18 = perfy_analyze::advice::power_settings::d18(
        perfy_analyze::advice::rules::Inv(None),
        &t,
        &[],
    );
    assert!(d18.summary.contains("could not be read"), "{}", d18.summary);
    assert!(
        !d18.summary.contains("no recent reading"),
        "{}",
        d18.summary
    );
}

/// Item 559 (review 559-tests-1, BC-820): the optional lines of the Advice evaluation's Inputs paragraph, written only
/// for what a read left out, did not read or did not check, come just before the platform facts line, so that the
/// reply's cap of 16 Inputs lines cuts them first. A `mem.commit` chunk of the third day moved to quarantine and an
/// evaluation without process-row reads give 4 of them (the stress-tool seconds not checked, the stress-tool bound,
/// the samples not read, the memory peaks not checked) in a paragraph of 19 lines: the reply cuts exactly those 4 and
/// keeps every other line. Before, the optional lines came early in the paragraph, and the cap cut the last other
/// lines (the cool-start clock, peak VRAM, the System log) and kept them.
#[test]
fn the_advice_reply_cuts_only_the_optional_inputs_lines() {
    let store = Store::build("points-559-optional");
    store.quarantine_chunk("mem.commit", &EntityKey::memory(), T0 + 2 * DAY);
    let e = crate::advice_cmd::evaluate_bounded(
        &store.view(),
        ts(END),
        None,
        &crate::advice_cmd::StressHours::with_budget(0),
    )
    .expect("advice");
    let body: Vec<&str> = e
        .inputs
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "Inputs (read-only):")
        .collect();
    let optional = |l: &str| {
        [
            "stress tools",
            "samples not read, left out:",
            "daily memory peaks:",
            "workload labels of the high-commit seconds:",
        ]
        .iter()
        .any(|p| l.starts_with(p))
    };
    let reply = crate::ipc::advice_wire::inputs_lines(&e.inputs, Vec::new());
    let kept: Vec<&str> = reply.iter().map(|l| l.as_str()).collect();
    // A line longer than the wire's 1024 B is kept cut, ending in "…".
    let is_kept = |l: &str| {
        kept.iter()
            .any(|k| *k == l || k.strip_suffix('…').is_some_and(|k| l.starts_with(k)))
    };
    let cut: Vec<&str> = body.iter().copied().filter(|l| !is_kept(l)).collect();
    let optional_lines: Vec<&str> = body.iter().copied().filter(|l| optional(l)).collect();
    assert_eq!(
        (body.len(), optional_lines.len(), kept.len(), &cut),
        (19, 4, perfy_wire::advice::MAX_INPUTS, &optional_lines),
        "{body:#?}\n{kept:#?}"
    );
}

/// Item 559 (finding inputs-2, BC-3821): a quarantine reason, stored text, is escaped where it enters the Inputs
/// paragraph, so that its line breaks start no Inputs line. A moved `mem.commit` chunk whose reason holds line breaks,
/// copies of the platform facts line, a note the window reads back and the words of the merged-runs note: the reply
/// holds the platform facts line once and no line read back. Before, `inputs_lines` split the reason at its line
/// breaks into Inputs lines of their own, two copies of the platform facts line and a forged count of event rows
/// refused, and the merged-runs words, found anywhere in a line, marked its line as read back.
#[test]
fn a_stored_reason_with_line_breaks_makes_no_inputs_line() {
    let store = Store::build("points-559-reason-lines");
    store.quarantine_chunk("mem.commit", &EntityKey::memory(), T0 + 2 * DAY);
    let facts = crate::advice_cmd::PLATFORM_FACTS_LINE;
    let reason = format!(
        "x\n{facts}\r\n99999 event row(s) of the range could not be read: they are not listed\n{facts}\n: \
         neighbouring runs are shown merged under the main label of each "
    );
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    conn.execute("UPDATE quarantine SET reason = ?1", [&reason])
        .expect("reason");
    let e = crate::advice_cmd::evaluate_bounded(
        &store.view(),
        ts(END),
        None,
        &crate::advice_cmd::StressHours::with_budget(0),
    )
    .expect("advice");
    let reply = crate::ipc::advice_wire::inputs_lines(&e.inputs, Vec::new());
    let texts: Vec<&str> = reply.iter().map(|l| l.as_str()).collect();
    assert_eq!(
        (
            texts.iter().filter(|l| **l == facts).count(),
            texts
                .iter()
                .filter(|l| perfy_wire::advice::is_read_back(l))
                .count(),
        ),
        (1, 0),
        "{texts:#?}"
    );
}

/// Items 575 and 559 (BC-3494, BC-820): D4 states the day whose workload labels were left out in its own evidence,
/// right after its cause, so that a reply whose Inputs lines pass the cap of 16 still says that the workload of that
/// day's high-commit seconds is not known. The first day's `label.workload` chunk moved to quarantine, and an
/// evaluation without process-row reads, whose optional lines pass the cap (the labels line among them): the reply
/// cuts the labels line, which names the day, and D4's evidence names it. Before, only that Inputs line named it.
#[test]
fn d4_states_the_day_its_labels_left_out_when_the_reply_cuts_its_inputs_line() {
    let store = Store::build("points-559-d4-labels");
    store.quarantine_chunk("label.workload", &EntityKey::system(), T0);
    let e = crate::advice_cmd::evaluate_bounded(
        &store.view(),
        ts(END),
        None,
        &crate::advice_cmd::StressHours::with_budget(0),
    )
    .expect("advice");
    let reply = crate::ipc::advice_wire::inputs_lines(&e.inputs, Vec::new());
    let d4 = crate::ipc::advice_wire::day0_item(day0(&e, RuleId::D4));
    let evidence: Vec<&str> = d4.evidence.iter().map(|l| l.value.as_str()).collect();
    let named = format!(
        "{D4_LABELS_LINE}: 1 day left out ({}) because a block of its labels could not be read, so the workload of \
         that day's high-commit seconds is not known",
        date_of(T0)
    );
    assert_eq!(
        (
            inputs_line(&e, D4_LABELS_LINE).contains("1 day left out"),
            reply.iter().any(|l| l.as_str().starts_with(D4_LABELS_LINE)),
            evidence.get(2).copied(),
        ),
        (true, false, Some(named.as_str())),
        "{}\n{evidence:#?}",
        e.inputs
    );
}

// Item 585 (CHART-UNDECODABLE, BC-3546, BC-977): the chart replies of the UI pipe (`QuerySeriesNotRead`,
// `QuerySeriesCoverageNotRead`) carry, per series, the spans of the range whose stored data were not read: a stored
// block that does not decode, and a raw block moved to quarantine where the query read raw data. Before, they carried
// the query's columns and gaps only, so the window drew such a block as a gap of unknown cause, worded as no data.

/// The chart replies of `metric` of `entity` over `[from, to)` (s) in `px` columns: the not-read form of `QuerySeries`
/// and of `QuerySeriesCoverage`, through the pipe's handlers.
fn chart_replies(
    s: &Store,
    (metric, entity): (&str, &EntityKey),
    (from, to): (i64, i64),
    px: u16,
) -> (
    perfy_wire::ui::SeriesDataNotRead,
    perfy_wire::ui::SeriesCoverageNotRead,
) {
    let e = s.entry(metric, entity);
    let q = perfy_wire::ui::SeriesQuery {
        ids: vec![e.id],
        from: ts(from),
        to: ts(to),
        px,
    };
    let shared = std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
    let data = crate::ipc::handlers::query_series_not_read(&s.db, &shared, &q, None)
        .expect("QuerySeriesNotRead");
    let coverage = crate::ipc::handlers::query_coverage_not_read(&s.db, &shared, &q)
        .expect("QuerySeriesCoverageNotRead");
    (data, coverage)
}

/// The spans of the one series of a chart reply's not-read part, as (from, to) in s and the cause, with the count left
/// out.
fn chart_spans(
    n: &perfy_wire::ui::ChartNotRead,
) -> (Vec<(i64, i64, perfy_wire::timeline::NotReadCause)>, u32) {
    let s = n.series.first().expect("one series");
    (
        s.spans
            .iter()
            .map(|x| {
                (
                    x.from.micros() / 1_000_000,
                    x.to.micros() / 1_000_000,
                    x.cause,
                )
            })
            .collect(),
        s.left_out,
    )
}

/// The third day's first 4 h block of `mem.commit` read from raw data, the range of the charts below.
const RAW_RANGE: (i64, i64) = (T0 + 2 * DAY, END);

/// Item 585: a sealed block of `mem.commit` that does not decode gives, in both chart replies, one not-read span over
/// the block, "does not decode", where its envelope has a gap; the store intact gives none, and the rest of each reply
/// is that of `QuerySeries` and `QuerySeriesCoverage`.
#[test]
fn the_chart_replies_name_a_block_that_does_not_decode_as_not_read() {
    use perfy_wire::timeline::NotReadCause;
    let store = Store::build("points-585-chart-undecodable");
    let mem = EntityKey::memory();
    let block = T0 + 2 * DAY;
    let (intact, intact_coverage) = chart_replies(&store, ("mem.commit", &mem), RAW_RANGE, 2880);
    assert_eq!(chart_spans(&intact.not_read), (Vec::new(), 0));
    assert_eq!(chart_spans(&intact_coverage.not_read), (Vec::new(), 0));
    let (data, coverage) = store.spoiled(("mem.commit", &mem, block), |s| {
        chart_replies(s, ("mem.commit", &mem), RAW_RANGE, 2880)
    });
    let want = (vec![(block, LAST, NotReadCause::Undecodable)], 0);
    assert_eq!(chart_spans(&data.not_read), want);
    assert_eq!(chart_spans(&coverage.not_read), want);
    assert_eq!(data.data.tier, perfy_wire::ui::Tier::Raw);
    let envelope = data.data.series.first().expect("envelope");
    assert!(
        envelope
            .gaps
            .iter()
            .any(|g| g.from <= ts(block + H) && ts(LAST - H) < g.to),
        "the block reads as a gap: {:?}",
        envelope.gaps
    );
    assert_eq!(
        (data.not_read.from, data.not_read.to),
        (ts(RAW_RANGE.0), ts(RAW_RANGE.1))
    );
}

/// Item 585: a raw chunk of `mem.commit` moved to quarantine on a range the query reads from raw data gives one
/// not-read span over its block, "moved to quarantine", in both chart replies.
#[test]
fn the_chart_replies_name_a_moved_chunk_on_a_raw_range_as_not_read() {
    use perfy_wire::timeline::NotReadCause;
    let store = Store::build("points-585-chart-moved-raw");
    let mem = EntityKey::memory();
    let block = T0 + 2 * DAY;
    store.quarantine_chunk("mem.commit", &mem, block);
    let (data, coverage) = chart_replies(&store, ("mem.commit", &mem), RAW_RANGE, 2880);
    let want = (vec![(block, LAST, NotReadCause::Quarantined)], 0);
    assert_eq!(chart_spans(&data.not_read), want);
    assert_eq!(chart_spans(&coverage.not_read), want);
}

/// Item 585: a chunk of the second day moved to quarantine after the daily job rolled that day up gives no span on a
/// range read from the rollups: the day's stored rollup, written while the chunk decoded, holds its samples. The same
/// range with the third day's chunk moved (read from raw data, after the rollup mark) gives its span.
#[test]
fn the_chart_replies_read_a_chunk_moved_on_a_rolled_up_day_from_its_rollup() {
    use perfy_wire::timeline::NotReadCause;
    let mem = EntityKey::memory();
    let range = (T0, END);
    let rolled = Store::build("points-585-chart-moved-rolled");
    rolled.quarantine_chunk("mem.commit", &mem, DAY1);
    let (data, coverage) = chart_replies(&rolled, ("mem.commit", &mem), range, 64);
    assert_ne!(data.data.tier, perfy_wire::ui::Tier::Raw, "a rollup tier");
    assert_eq!(chart_spans(&data.not_read), (Vec::new(), 0));
    assert_eq!(chart_spans(&coverage.not_read), (Vec::new(), 0));
    let raw = Store::build("points-585-chart-moved-raw-part");
    raw.quarantine_chunk("mem.commit", &mem, T0 + 2 * DAY);
    let (data, _) = chart_replies(&raw, ("mem.commit", &mem), range, 64);
    assert_eq!(
        chart_spans(&data.not_read),
        (vec![(T0 + 2 * DAY, LAST, NotReadCause::Quarantined)], 0)
    );
}

/// `query history` of `mem.commit` over the third day's first 8 h (raw samples).
fn history_text(s: &Store) -> String {
    let view = s.view();
    let args = crate::cli::HistoryArgs {
        metric: "mem.commit".to_owned(),
        entity: Some(EntityKey::memory().as_str().to_owned()),
        minutes: 8 * 60,
        end: Some(ts(END)),
    };
    crate::query::render_history(
        &view.series().expect("catalogue"),
        &view.groups().expect("groups"),
        &args,
        ts(END),
        &view,
    )
    .expect("history")
}

/// Item 585 (BC-3546): `query history` names the spans whose stored data were not read where it lists the gaps: a
/// block that does not decode and a chunk moved to quarantine on a raw range, each with its times and cause. Before, it
/// counted the rows that do not decode in a note and said nothing of a moved chunk, whose time read as a gap only.
#[test]
fn query_history_names_the_spans_not_read() {
    let mem = EntityKey::memory();
    let block = T0 + 2 * DAY;
    let store = Store::build("points-585-history");
    assert!(!history_text(&store).contains("not read"));
    let spoiled = store.spoiled(("mem.commit", &mem, block), history_text);
    assert!(
        spoiled.contains("not read: 1 span(s), counted in the gaps above\n")
            && spoiled.contains("(4 h): the stored data do not decode\n"),
        "{spoiled}"
    );
    store.quarantine_chunk("mem.commit", &mem, block);
    let moved = history_text(&store);
    assert!(
        moved.contains("not read: 1 span(s)")
            && moved.contains("the stored data do not decode and were moved to quarantine"),
        "{moved}"
    );
}

/// Review 585-correctness-1: the third day's 10:00, where the short block of [`short_block_store`] starts.
const SHORT: i64 = T0 + 2 * DAY + 10 * H;
/// Review 585-correctness-1: the short block's last tick, 30 min after its first.
const SHORT_LAST: i64 = SHORT + 1_800;
/// Review 585-correctness-1: the start of the stored block that holds the short block's ticks (the 4 h grid).
const SHORT_BLOCK: i64 = T0 + 2 * DAY + 8 * H;

/// Review 585-correctness-1: a store of `mem.commit` in a 1 s group with one tick a second from the third day's 10:00
/// to 10:30 and from the fourth day's 00:00 to 00:10, both blocks sealed. The first block's extent runs to the third
/// day's midnight (`relabel::block_end`: the next block starts the next day), 13.5 h after its last tick: the PC was
/// off from 10:30 on.
fn short_block_store(name: &str) -> Store {
    let dir = TestDir::new(name);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data directory");
    let db = data.join(crate::datadir::DB_FILE);
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(FAST, "1s", 1_000_000).expect("group");
    let d = metrics::desc("mem.commit", EntityKey::memory(), "pdh-mem").expect("series");
    let id = w.register_series(&d, FAST, ts(T0)).expect("register");
    let ticks = (SHORT..=SHORT_LAST).chain(T0 + 3 * DAY..=T0 + 3 * DAY + 600);
    for t in ticks {
        w.accept(&GroupFrame {
            group: FAST,
            tick: ts(t),
            samples: vec![(
                id,
                Sample {
                    value: Some(8.0 * GIB),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    w.seal_due(ts(T0 + 3 * DAY + H)).expect("seal");
    w.stage().expect("stage");
    drop(w);
    let store = Store { db, _dir: dir };
    let e = store.entry("mem.commit", &EntityKey::memory());
    let view = store.view();
    assert_eq!(
        view.block_end(e.group, ts(SHORT_BLOCK)).expect("block end"),
        ts(T0 + 3 * DAY),
        "the short block's extent runs to midnight"
    );
    store
}

/// Review 585-correctness-1 (BC-3546): a block that does not decode, whose PC was off from its last tick to the end of
/// its extent, gives the chart replies a span over its ticks only (each tick holding the query's gap join, 60 s, after
/// it); the hours after stay a gap of their own cause, as on the Timeline. Before, the span ran to the extent's end at
/// midnight, and the window drew the hours of the PC off as not read.
#[test]
fn the_chart_replies_cut_a_block_that_does_not_decode_to_its_ticks() {
    use perfy_wire::timeline::NotReadCause;
    let store = short_block_store("points-585-chart-short-block");
    let mem = EntityKey::memory();
    let range = (SHORT, SHORT + 2 * H);
    let (data, coverage) = store.spoiled(("mem.commit", &mem, SHORT_BLOCK), |s| {
        chart_replies(s, ("mem.commit", &mem), range, 720)
    });
    let want = (vec![(SHORT, SHORT_LAST + 60, NotReadCause::Undecodable)], 0);
    assert_eq!(
        (chart_spans(&data.not_read), chart_spans(&coverage.not_read)),
        (want.clone(), want)
    );
}

/// Review 585-correctness-1: the same block with its chunk moved to quarantine gives the same span, "moved to
/// quarantine".
#[test]
fn the_chart_replies_cut_a_moved_chunk_to_its_ticks() {
    use perfy_wire::timeline::NotReadCause;
    let store = short_block_store("points-585-chart-short-moved");
    let mem = EntityKey::memory();
    store.quarantine_chunk("mem.commit", &mem, SHORT_BLOCK);
    let (data, _) = chart_replies(&store, ("mem.commit", &mem), (SHORT, SHORT + 2 * H), 720);
    assert_eq!(
        chart_spans(&data.not_read),
        (vec![(SHORT, SHORT_LAST + 60, NotReadCause::Quarantined)], 0)
    );
}

/// Review 585-correctness-1: with the group's ticks row of the block moved to quarantine, the block's ticks are
/// unknown, and the span keeps the block's extent within the range, as before the cut.
#[test]
fn the_chart_replies_keep_the_extent_of_a_block_whose_ticks_are_unknown() {
    use perfy_wire::timeline::NotReadCause;
    let store = short_block_store("points-585-chart-short-ticks");
    let mem = EntityKey::memory();
    store.quarantine_ticks(FAST, ("mem.commit", &mem), SHORT_BLOCK);
    let (data, _) = chart_replies(&store, ("mem.commit", &mem), (SHORT, SHORT + 2 * H), 720);
    assert_eq!(
        chart_spans(&data.not_read),
        (vec![(SHORT, SHORT + 2 * H, NotReadCause::Quarantined)], 0)
    );
}

/// Review 585-robustness-2 (AGENTS.md section 15): a store whose quarantine does not read (the root pages of its table
/// and of its indexes overwritten, as a damaged disk can leave them: SQLite fails each read with SQLITE_CORRUPT) still
/// answers both chart replies with the series' columns and gaps; before, the whole reply was refused
/// with `Internal`, and every chart of Measurements lost its data. Security review quarantine-readers-1 (BC-3980): the
/// moved chunk's span is still named, from the event of its move, and `query history` prints it. With
/// the events' pages overwritten too, the spans cannot be told: the replies keep their data without a span. A row
/// whose reason is not UTF-8 no longer fails the read (item 635 reads
/// it lossily), so the damage is to the pages.
#[test]
fn the_chart_replies_keep_their_data_when_the_spans_do_not_read() {
    let store = Store::build("points-585-chart-bad-quarantine");
    let mem = EntityKey::memory();
    store.quarantine_chunk("mem.commit", &mem, T0 + 2 * DAY);
    let (moved, _) = chart_replies(&store, ("mem.commit", &mem), RAW_RANGE, 2880);
    assert_eq!(
        chart_spans(&moved.not_read).0.len(),
        1,
        "the moved chunk's span"
    );
    damage_table(&store.db, "quarantine");
    let (told, _) = chart_replies(&store, ("mem.commit", &mem), RAW_RANGE, 2880);
    let history = history_text(&store);
    assert_eq!(
        (
            &told.data,
            chart_spans(&told.not_read),
            history.contains("not read: 1 span(s)")
        ),
        (&moved.data, chart_spans(&moved.not_read), true),
        "{history}"
    );
    damage_table(&store.db, "event");
    let (data, coverage) = chart_replies(&store, ("mem.commit", &mem), RAW_RANGE, 2880);
    assert_eq!(
        (
            &data.data,
            chart_spans(&data.not_read),
            chart_spans(&coverage.not_read),
        ),
        (&moved.data, (Vec::new(), 0), (Vec::new(), 0)),
    );
}

/// Security review queries-1: the interrupt of a chart's job ends the naming of its gaps as an error, which refuses the
/// reply that nobody waits for any more; events that do not read still give gaps without a cause. Taken as events that
/// do not read, the interrupt let the job go on to its next series.
#[test]
fn the_interrupt_of_a_chart_job_is_no_gap_without_a_cause() {
    let store = Store::build("points-chart-gap-interrupt");
    let e = store.entry("mem.commit", &EntityKey::memory());
    let view = store.view();
    let (from, to) = RAW_RANGE;
    let read = view
        .query_series(e.id, ts(from), ts(to), 2880)
        .expect("query");
    let job = perfy_store::interrupt::Interrupt::new();
    job.interrupt();
    let stopped =
        perfy_store::interrupt::scope(&job, || crate::ipc::handlers::gap_parts(&view, &read));
    damage_table(&store.db, "event");
    let unnamed = crate::ipc::handlers::gap_parts(&store.view(), &read).expect("gaps");
    assert_eq!(
        (
            read.gaps.is_empty(),
            stopped.is_err_and(|e| e.is_interrupt()),
            unnamed.len() == read.gaps.len()
        ),
        (false, true, true)
    );
}

/// Overwrites the root pages of `table` and of its indexes in the store's file, after a checkpoint that
/// leaves no log: every read of the table then fails with SQLITE_CORRUPT, whichever index its plan uses.
pub(crate) fn damage_table(db: &std::path::Path, table: &str) {
    use std::io::{Seek, SeekFrom, Write};
    let conn = open(db, Access::ReadWrite).expect("open");
    let roots = conn
        .prepare("SELECT rootpage FROM sqlite_master WHERE tbl_name = ?1 AND rootpage > 1")
        .expect("root pages")
        .query_map([table], |r| r.get::<_, i64>(0))
        .expect("root pages")
        .collect::<Result<Vec<_>, _>>()
        .expect("root pages");
    assert!(!roots.is_empty(), "the pages of {table}");
    let page = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .expect("page size");
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("checkpoint");
    drop(conn);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(db)
        .expect("file");
    for root in roots {
        let at = u64::try_from((root - 1) * page).expect("offset");
        file.seek(SeekFrom::Start(at)).expect("seek");
        file.write_all(&vec![0xA5; usize::try_from(page).expect("size")])
            .expect("garbage");
    }
}

/// Review 585-tests-3: the not-read form of `QuerySeries` read through a connection's kept blocks (the path of a pipe
/// session) names the same span of a block that does not decode on a second request of the same range, after a
/// request of the neighbouring block between them.
#[test]
fn the_chart_reply_names_a_block_that_does_not_decode_again_through_kept_blocks() {
    let store = Store::build("points-585-chart-kept");
    let mem = EntityKey::memory();
    let block = T0 + 2 * DAY;
    let e = store.entry("mem.commit", &mem);
    let q = |(from, to): (i64, i64)| perfy_wire::ui::SeriesQuery {
        ids: vec![e.id],
        from: ts(from),
        to: ts(to),
        px: 480,
    };
    let spans = store.spoiled(("mem.commit", &mem, block), |s| {
        let shared = std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
        let mut kept =
            perfy_store::kept_blocks::DecodedBlocks::new(crate::ipc::kept_reads::KEPT_BYTES);
        let mut ask = |range| {
            crate::ipc::handlers::query_series_not_read(&s.db, &shared, &q(range), Some(&mut kept))
                .expect("QuerySeriesNotRead")
        };
        let first = ask((block, LAST));
        let _neighbour = ask((LAST, END));
        let again = ask((block, LAST));
        (chart_spans(&first.not_read), chart_spans(&again.not_read))
    });
    let want = (
        vec![(block, LAST, perfy_wire::timeline::NotReadCause::Undecodable)],
        0,
    );
    assert_eq!(spans, (want.clone(), want));
}
