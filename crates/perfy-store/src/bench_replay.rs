//! The `bench-format` replay (M2c, storage.md §13): recorded frames and process sections, in tick order, through
//! the real writer into a scratch store, under one configuration of the format.
//!
//! The input is what a lossless trace holds (`perfy-replay`): per run of the recording host, its sample groups
//! and series descriptions, then its frames (f64 values) with the process section of their tick. The replay
//! registers the groups and series in the scratch store as the collector does, maps the run's series ids to the
//! store's, applies the configuration, hands every frame to [`Writer::accept_with_processes`] and runs the
//! maintenance the collector's writer thread runs (`seal_due` every 60 s of tick time). Nothing else differs
//! from the service's write path: quantisation, stage commits, sealing, idle thinning, day compaction and
//! rollups are the store's own code.
//!
//! Configurations ([`BenchConfig`]): the LSB of every series divided by a factor (1: the resolution table of
//! storage.md §9; 10: one decimal finer, about the storage research's defaults), and idle thinning of the
//! process rows on or off (off: every recorded section is kept, as without the online classifier). The
//! classifier's label series are not produced here: a trace holds the recorded frames only.

use crate::jobs::{JobPolicy, JobReport};
use crate::writer::{StagePolicy, Writer, WriterError};
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::process::{Activity, ProcessSection};
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// Tick time between two maintenance passes (the collector's `MAINTENANCE_EVERY`).
pub const MAINTENANCE_US: i64 = 60_000_000;
const DAY_US: i64 = 86_400_000_000;

/// One configuration of the format.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BenchConfig {
    /// Every series' LSB is divided by this (1 = the resolution table).
    pub lsb_divisor: f64,
    /// Idle thinning of process rows (storage.md §5): off keeps every section.
    pub idle_thinning: bool,
}

impl BenchConfig {
    /// The service's format: the resolution table and idle thinning.
    pub const DEFAULT: BenchConfig = BenchConfig {
        lsb_divisor: 1.0,
        idle_thinning: true,
    };
}

/// What the replay saw and did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayCounts {
    pub runs: u64,
    pub frames: u64,
    /// Frames the writer refused (a tick not after the group's last tick).
    pub refused: u64,
    /// Samples of series the run did not declare (dropped).
    pub unknown_samples: u64,
    pub samples: u64,
    /// Process sections by recorded keep hint: unknown, active, idle.
    pub sections: [u64; 3],
    pub rows: u64,
    pub first_tick: Option<Timestamp>,
    pub last_tick: Option<Timestamp>,
}

/// Time spent in the writer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayTimes {
    /// Frames: quantisation, open block, stage commits, seals at block boundaries.
    pub frames: Duration,
    /// Maintenance and the final seal.
    pub seal: Duration,
    /// The daily jobs (rollups, day compaction, process and label aggregates).
    pub daily: Duration,
}

/// A replay into one scratch store.
pub struct BenchReplay {
    writer: Writer,
    config: BenchConfig,
    /// The current run's series ids to the store's.
    ids: HashMap<SeriesId, SeriesId>,
    groups: BTreeMap<GroupId, i64>,
    next_maintenance: Option<Timestamp>,
    counts: ReplayCounts,
    times: ReplayTimes,
}

impl BenchReplay {
    /// A replay into the store of `conn` (a new database).
    pub fn new(conn: Connection, config: BenchConfig) -> BenchReplay {
        BenchReplay {
            writer: Writer::new(conn, StagePolicy::default()),
            config,
            ids: HashMap::new(),
            groups: BTreeMap::new(),
            next_maintenance: None,
            counts: ReplayCounts::default(),
            times: ReplayTimes::default(),
        }
    }

    /// Starts a run of the recording host: its groups (id, period µs) and its series, registered at `at`
    /// (the run's first tick). A series keeps its store id across runs (same key).
    pub fn begin_run(
        &mut self,
        groups: &[(GroupId, i64)],
        series: &[(SeriesId, GroupId, SeriesDesc)],
        at: Timestamp,
    ) -> Result<(), WriterError> {
        for (id, period) in groups {
            if self.groups.get(id) != Some(period) {
                self.writer
                    .register_group(*id, &format!("g{}", id.0), *period)?;
                self.groups.insert(*id, *period);
            }
        }
        self.ids.clear();
        for (trace_id, group, desc) in series {
            let mut desc = desc.clone();
            if self.config.lsb_divisor != 1.0 {
                desc.resolution = Resolution::new(desc.resolution.lsb() / self.config.lsb_divisor)
                    .unwrap_or(desc.resolution);
            }
            let id = self.writer.register_series(&desc, *group, at)?;
            self.ids.insert(*trace_id, id);
        }
        self.counts.runs += 1;
        Ok(())
    }

    /// One recorded frame with the process section of its tick.
    pub fn entry(
        &mut self,
        frame: &GroupFrame,
        section: Option<&ProcessSection>,
    ) -> Result<(), WriterError> {
        let mut mapped = GroupFrame {
            group: frame.group,
            tick: frame.tick,
            samples: Vec::with_capacity(frame.samples.len()),
        };
        for (id, sample) in &frame.samples {
            match self.ids.get(id) {
                Some(store_id) => mapped.samples.push((*store_id, *sample)),
                None => self.counts.unknown_samples += 1,
            }
        }
        mapped.samples.sort_by_key(|(id, _)| *id);
        let mut section = section.cloned();
        if let Some(s) = &mut section {
            let hint = match s.activity {
                Activity::Unknown => 0,
                Activity::Active => 1,
                Activity::Idle => 2,
            };
            self.counts.sections[hint] += 1;
            self.counts.rows += s.data.rows.len() as u64;
            if !self.config.idle_thinning {
                s.activity = Activity::Unknown;
            }
        }
        let start = Instant::now();
        let accepted = self
            .writer
            .accept_with_processes(&mapped, section.as_ref())?;
        self.times.frames += start.elapsed();
        self.counts.frames += 1;
        self.counts.samples += mapped.samples.len() as u64;
        if !accepted {
            self.counts.refused += 1;
        }
        self.counts.first_tick = self.counts.first_tick.or(Some(frame.tick));
        self.counts.last_tick = Some(frame.tick);
        let due = *self.next_maintenance.get_or_insert(frame.tick);
        if frame.tick >= due {
            let start = Instant::now();
            self.writer.seal_due(frame.tick)?;
            self.times.seal += start.elapsed();
            self.next_maintenance = frame.tick.checked_add_micros(MAINTENANCE_US);
        }
        Ok(())
    }

    /// The day after the last tick, 00:05 UTC: every recorded day is then a completed day.
    pub fn after_last_day(&self) -> Option<Timestamp> {
        let last = self.counts.last_tick?.micros();
        Some(Timestamp::from_micros(
            (last.div_euclid(DAY_US) + 1) * DAY_US + 300_000_000,
        ))
    }

    /// Commits what is pending and seals every block that ended at or before `now`.
    pub fn seal_until(&mut self, now: Timestamp) -> Result<(), WriterError> {
        let start = Instant::now();
        self.writer.stage()?;
        self.writer.seal_due(now)?;
        self.times.seal += start.elapsed();
        Ok(())
    }

    /// Runs the daily job at `now` (rollups, day compaction, aggregates; nothing is old enough to be deleted).
    pub fn run_daily(&mut self, now: Timestamp) -> Result<JobReport, WriterError> {
        let start = Instant::now();
        let report = self.writer.run_daily(now, &JobPolicy::default())?;
        self.times.daily += start.elapsed();
        Ok(report)
    }

    pub fn counts(&self) -> ReplayCounts {
        self.counts
    }

    pub fn times(&self) -> ReplayTimes {
        self.times
    }

    pub fn connection(&self) -> &Connection {
        self.writer.connection()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Access, open};
    use crate::format_stats::format_stats;
    use perfy_model::frame::{Sample, SampleFlags};
    use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
    use perfy_model::process::{OtherBucket, ProcessRow, ProcessTick};
    use perfy_model::units::Unit;
    use perfy_testkit::TestDir;
    use std::sync::Arc;

    /// 2026-10-05T00:00:00Z.
    const T0: i64 = 1_791_158_400;

    fn temperature() -> SeriesDesc {
        SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new("cpu.tctl").expect("metric"),
                entity: EntityKey::cpu_package(0),
                source: SourceName::new("test").expect("source"),
            },
            unit: Unit::Celsius,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(0.1).expect("lsb"),
            counter_bits: None,
        }
    }

    fn section(s: i64, activity: Activity) -> ProcessSection {
        ProcessSection {
            group: GroupId(1),
            tick: Timestamp::from_secs(T0 + s),
            activity,
            data: ProcessTick {
                rows: vec![ProcessRow {
                    pid: 4,
                    create_time: 1,
                    parent_pid: 0,
                    image: Arc::from("a.exe"),
                    cpu_time: Some(10_000),
                    working_set: 1 << 20,
                    private_bytes: 1 << 20,
                    io_read_bytes: None,
                    io_write_bytes: None,
                    threads: 1,
                    max_thread_busy: None,
                    busiest_thread_id: None,
                    saturated_threads: 0,
                    session: None,
                    in_run: false,
                    run_render: false,
                    gpu: None,
                }],
                other: OtherBucket::default(),
                foreground: None,
            },
        }
    }

    /// A deterministic pseudo-random number of tick `s` (SplitMix64).
    fn noise(s: i64) -> u64 {
        let mut z = (s as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Replays `seconds` of one series at 1 Hz in two runs (trace ids 7 then 3 for the same key) with an idle
    /// process section every second; returns the store's statistics after the daily job.
    fn replay(
        dir: &TestDir,
        config: BenchConfig,
        seconds: i64,
    ) -> (ReplayCounts, crate::format_stats::FormatStats) {
        let conn = open(&dir.join("bench.db"), Access::ReadWrite).expect("open");
        let mut b = BenchReplay::new(conn, config);
        for (run, trace_id) in [(0, 7u32), (1, 3u32)] {
            let from = run * seconds / 2;
            b.begin_run(
                &[(GroupId(1), 1_000_000)],
                &[(SeriesId(trace_id), GroupId(1), temperature())],
                Timestamp::from_secs(T0 + from),
            )
            .expect("run");
            for s in from..from + seconds / 2 {
                let frame = GroupFrame {
                    group: GroupId(1),
                    tick: Timestamp::from_secs(T0 + s),
                    samples: vec![(
                        SeriesId(trace_id),
                        Sample {
                            value: Some(40.0 + 0.01 * (noise(s) % 97) as f64),
                            flags: SampleFlags::NONE,
                        },
                    )],
                };
                b.entry(&frame, Some(&section(s, Activity::Idle)))
                    .expect("entry");
            }
        }
        let now = b.after_last_day().expect("ticks");
        b.seal_until(now).expect("seal");
        b.run_daily(now).expect("daily");
        (b.counts(), format_stats(b.connection()).expect("stats"))
    }

    #[test]
    fn runs_map_to_one_series_and_every_frame_is_stored() {
        let dir = TestDir::new("bench-replay-default");
        let (counts, stats) = replay(&dir, BenchConfig::DEFAULT, 7200);
        assert_eq!(counts.runs, 2);
        assert_eq!(counts.frames, 7200);
        assert_eq!(counts.refused + counts.unknown_samples, 0);
        assert_eq!(counts.sections, [0, 0, 7200]);
        assert_eq!(stats.by_class["temperature"].series, 1);
        assert_eq!(stats.by_class["temperature"].cost.samples, 7200);
        // The day is compacted into one block, rolled up, and the idle rows thinned to the 10 s grid.
        assert_eq!(stats.ticks.chunks, 1);
        assert_eq!(stats.l1.chunks, 1);
        assert_eq!(stats.processes.samples, 720);
    }

    #[test]
    fn a_finer_resolution_and_no_thinning_change_only_their_parts() {
        let dir = TestDir::new("bench-replay-fine");
        let fine = BenchConfig {
            lsb_divisor: 10.0,
            idle_thinning: false,
        };
        let (_, stats) = replay(&dir, fine, 7200);
        assert_eq!(stats.by_class["temperature"].resolutions.len(), 1);
        let lsb = stats.by_class["temperature"].resolutions[0];
        assert!((lsb - 0.01).abs() < 1e-12, "{lsb}");
        assert_eq!(stats.processes.samples, 7200);
        let dir = TestDir::new("bench-replay-coarse");
        let (_, coarse) = replay(&dir, BenchConfig::DEFAULT, 7200);
        assert!(
            stats.by_class["temperature"].cost.bytes > coarse.by_class["temperature"].cost.bytes,
            "a finer LSB keeps the 0.01 °C noise"
        );
    }
}
