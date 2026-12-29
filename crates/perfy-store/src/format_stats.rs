//! Storage format statistics (M2c, storage.md §9 and §13): what each part of a store costs, by value codec and by
//! series class, for `bench-format` and the format freeze (`docs/dev/storage-format.md`).
//!
//! Unlike [`crate::stats::efficiency`] (aggregate queries only, cheap enough for `doctor`), this reads and decodes
//! every sealed chunk, ticks and process blob, so it also times the decoders. A chunk or ticks blob longer than its
//! kind's cap is refused unread and counted as undecodable (item 518, BC-3327). A raw sample is one slot of a stored
//! chunk (valid or not), as in `stats`. The series class is the quantity of the resolution table (storage.md §9),
//! taken from the metric's unit and name; the label series of the classifier (source `analytics`) are a class of
//! their own.

use crate::chunk::{chunk_data, decode_chunk};
use crate::for64::Codec;
use crate::procs::decode_proc_block;
use crate::ticks::{decode_ticks, ticks_data};
use perfy_model::units::Unit;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

/// Offset of the codec byte in an envelope (`"PF"`, kind, version, codec).
const CODEC_OFFSET: usize = 4;

/// Bytes and samples of a set of chunks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cost {
    pub chunks: u64,
    /// Sample slots (valid or not).
    pub samples: u64,
    pub valid: u64,
    /// Blob bytes (envelope included).
    pub bytes: u64,
}

impl Cost {
    /// `valid` is the stored `valid_count` column, outside the blob's CRC (BC-66, N3R-F11): the sums saturate.
    fn add(&mut self, samples: u64, valid: u64, bytes: u64) {
        self.chunks = self.chunks.saturating_add(1);
        self.samples = self.samples.saturating_add(samples);
        self.valid = self.valid.saturating_add(valid);
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Bytes per sample slot.
    pub fn bytes_per_sample(&self) -> Option<f64> {
        (self.samples > 0).then(|| self.bytes as f64 / self.samples as f64)
    }
}

/// The class of a series: a row of the resolution table, or the classifier's labels.
pub fn class_of(metric: &str, unit: Option<Unit>, source: &str) -> &'static str {
    if source == "analytics" {
        return "labels";
    }
    match unit {
        Some(Unit::Ratio) => "utilisation and ratios",
        Some(Unit::Celsius) => "temperature",
        Some(Unit::Watt) => "power",
        Some(Unit::Joule) => "energy",
        Some(Unit::Volt) => "voltage",
        Some(Unit::Ampere) => "current",
        Some(Unit::Hertz) => "clock",
        Some(Unit::Byte) => "memory and bytes",
        Some(Unit::BytePerSecond) if metric.contains(".link.") => "link speed",
        Some(Unit::BytePerSecond) => "byte rate",
        Some(Unit::Second) => "time",
        Some(Unit::Count) => "counts and states",
        Some(Unit::PerSecond) => "event rate",
        Some(Unit::RevolutionsPerMinute) => "fan speed",
        Some(Unit::DecibelMilliwatt) => "signal",
        None => "unknown unit",
    }
}

/// One series class.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClassCost {
    pub series: u64,
    /// The distinct resolutions (SI value of one LSB) of its series, ascending.
    pub resolutions: Vec<f64>,
    pub cost: Cost,
}

/// What a store's blobs cost.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormatStats {
    /// Raw chunks by value codec (index = codec byte: EMPTY, CONST, RLE, FOR64).
    pub by_codec: [Cost; 4],
    /// Raw chunks by series class.
    pub by_class: BTreeMap<&'static str, ClassCost>,
    /// Ticks blobs: rows, ticks, bytes.
    pub ticks: Cost,
    /// Process blobs: blocks (`chunks`), stored rows (`samples`), ticks (`valid`), bytes.
    pub processes: Cost,
    /// Stage rows (not yet sealed): rows, bytes.
    pub stage: Cost,
    /// Numeric rollups L1 and L2, label rollups: rows (`chunks`), buckets (`samples`), bytes.
    pub l1: Cost,
    pub l2: Cost,
    pub label_rollups: Cost,
    /// Rows of the tables that are kept forever and are not blobs of the above (events, episodes, sessions,
    /// inventory snapshots), with their blob bytes.
    pub events: Cost,
    /// Sum of the 1 s group's tick intervals of at most 1.5 s (seconds the store covers at 1 Hz).
    pub covered_seconds: u64,
    /// Used and free bytes of the file (`page_count`, `freelist_count`).
    pub file_bytes: u64,
    pub free_bytes: u64,
    /// Time spent decoding the chunks, ticks and process blobs.
    pub decode_time: Duration,
    /// Blobs that failed to decode (not counted above).
    pub undecodable: u64,
}

/// A statistics query failed.
#[derive(Debug)]
pub struct StatsError(pub String);

impl fmt::Display for StatsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StatsError {}

impl From<rusqlite::Error> for StatsError {
    fn from(e: rusqlite::Error) -> Self {
        StatsError(format!("SQLite: {e}"))
    }
}

fn u(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// Reads and decodes every sealed blob of the store.
pub fn format_stats(conn: &Connection) -> Result<FormatStats, StatsError> {
    let mut out = FormatStats::default();
    let mut decode_time = Duration::ZERO;
    let mut series_of_class: BTreeMap<&'static str, BTreeMap<i64, f64>> = BTreeMap::new();
    {
        // Item 518 (BC-3327): each blob through its size cap; a longer one is refused unread and counted as
        // undecodable.
        let mut st = conn.prepare(concat!(
            "SELECT c.series, c.valid_count, ",
            chunk_data!("c.data"),
            ", s.scale, s.source, m.name, m.unit FROM raw_chunk c \
             JOIN series s ON s.id = c.series JOIN metric m ON m.id = s.metric"
        ))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let series: i64 = r.get(0)?;
            let valid = u(r.get(1)?);
            let Ok(data) = crate::chunk::stored(r.get_ref(2)?) else {
                out.undecodable += 1;
                continue;
            };
            let scale: f64 = r.get(3)?;
            let source: String = r.get(4)?;
            let metric: String = r.get(5)?;
            let unit = u8::try_from(r.get::<_, i64>(6)?)
                .ok()
                .and_then(Unit::from_code);
            let start = Instant::now();
            let decoded = decode_chunk(data);
            decode_time += start.elapsed();
            let Ok(samples) = decoded else {
                out.undecodable += 1;
                continue;
            };
            let n = samples.len() as u64;
            let bytes = data.len() as u64;
            let codec = data
                .get(CODEC_OFFSET)
                .copied()
                .and_then(Codec::from_byte)
                .map_or(0, |c| c as usize);
            // A stored count above the chunk's slots counts the slots (N3R-F11).
            let valid = valid.min(n);
            if let Some(c) = out.by_codec.get_mut(codec) {
                c.add(n, valid, bytes);
            }
            let class = class_of(&metric, unit, &source);
            out.by_class
                .entry(class)
                .or_default()
                .cost
                .add(n, valid, bytes);
            series_of_class
                .entry(class)
                .or_default()
                .insert(series, scale);
        }
    }
    for (class, series) in series_of_class {
        let entry = out.by_class.entry(class).or_default();
        entry.series = series.len() as u64;
        let mut res: Vec<f64> = series.into_values().collect();
        res.sort_by(f64::total_cmp);
        res.dedup();
        entry.resolutions = res;
    }
    {
        let mut st = conn.prepare(concat!(
            "SELECT ",
            ticks_data!("t.data"),
            ", g.period_us FROM raw_ticks t JOIN sample_group g ON g.id = t.sample_group"
        ))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let Ok(data) = crate::ticks::stored(r.get_ref(0)?) else {
                out.undecodable += 1;
                continue;
            };
            let period: i64 = r.get(1)?;
            let start = Instant::now();
            let decoded = decode_ticks(data);
            decode_time += start.elapsed();
            let Ok(ticks) = decoded else {
                out.undecodable += 1;
                continue;
            };
            out.ticks
                .add(ticks.len() as u64, ticks.len() as u64, data.len() as u64);
            if period == 1_000_000 {
                out.covered_seconds += ticks
                    .windows(2)
                    .filter(|w| w[1].micros_since(w[0]) <= 1_500_000)
                    .count() as u64;
            }
        }
    }
    {
        let mut st = conn.prepare("SELECT data FROM proc_block")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let data: Vec<u8> = r.get(0)?;
            let start = Instant::now();
            let decoded = decode_proc_block(&data);
            decode_time += start.elapsed();
            let Ok(ticks) = decoded else {
                out.undecodable += 1;
                continue;
            };
            let rows_n: usize = ticks.iter().map(|t| t.rows.len()).sum();
            out.processes
                .add(rows_n as u64, ticks.len() as u64, data.len() as u64);
        }
    }
    let sum = |sql: &str| -> Result<Cost, StatsError> {
        Ok(conn.query_row(sql, [], |r| {
            Ok(Cost {
                chunks: u(r.get(0)?),
                samples: u(r.get(1)?),
                valid: 0,
                bytes: u(r.get(2)?),
            })
        })?)
    };
    out.stage = sum("SELECT count(*), 0, coalesce(sum(octet_length(data)), 0) FROM stage")?;
    out.l1 = sum(
        "SELECT count(*), count(*) * 1440, coalesce(sum(octet_length(data)), 0) FROM rollup WHERE level = 60",
    )?;
    out.l2 = sum(
        "SELECT count(*), count(*) * 24, coalesce(sum(octet_length(data)), 0) FROM rollup WHERE level = 3600",
    )?;
    out.label_rollups =
        sum("SELECT count(*), 0, coalesce(sum(octet_length(data)), 0) FROM label_rollup")?;
    out.events = sum(
        "SELECT (SELECT count(*) FROM event) + (SELECT count(*) FROM episode) \
         + (SELECT count(*) FROM workload_session) + (SELECT count(*) FROM inventory_snapshot), 0, \
         (SELECT coalesce(sum(octet_length(data)), 0) FROM event) + (SELECT coalesce(sum(octet_length(top)), 0) FROM episode) \
         + (SELECT coalesce(sum(octet_length(summary)), 0) FROM workload_session) \
         + (SELECT coalesce(sum(octet_length(data)), 0) FROM inventory_snapshot)",
    )?;
    let pragma = |name: &str| -> Result<u64, StatsError> {
        Ok(u(conn.pragma_query_value(None, name, |r| r.get(0))?))
    };
    let page = pragma("page_size")?;
    out.file_bytes = pragma("page_count")? * page;
    out.free_bytes = pragma("freelist_count")? * page;
    out.decode_time = decode_time;
    Ok(out)
}

impl FormatStats {
    /// Raw chunk and ticks bytes over the raw sample slots (the storage.md §9 measure).
    pub fn raw_bytes_per_sample(&self) -> Option<f64> {
        let samples: u64 = self.by_codec.iter().map(|c| c.samples).sum();
        let bytes: u64 = self.by_codec.iter().map(|c| c.bytes).sum::<u64>() + self.ticks.bytes;
        (samples > 0).then(|| bytes as f64 / samples as f64)
    }

    /// Raw chunk bytes.
    pub fn chunk_bytes(&self) -> u64 {
        self.by_codec.iter().map(|c| c.bytes).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Access, open};
    use crate::writer::{StagePolicy, Writer};
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::identity::{
        EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName,
    };
    use perfy_model::time::Timestamp;
    use perfy_model::units::Resolution;
    use perfy_testkit::TestDir;

    fn desc(metric: &str, unit: Unit, lsb: f64) -> SeriesDesc {
        SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).expect("metric"),
                entity: EntityKey::cpu_package(0),
                source: SourceName::new("test").expect("source"),
            },
            unit,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(lsb).expect("lsb"),
            counter_bits: None,
        }
    }

    #[test]
    fn classes_follow_the_resolution_table() {
        assert_eq!(
            class_of("cpu.tctl", Some(Unit::Celsius), "rmsdk"),
            "temperature"
        );
        assert_eq!(
            class_of("net.link.rx", Some(Unit::BytePerSecond), "iphlp"),
            "link speed"
        );
        assert_eq!(
            class_of("net.rx", Some(Unit::BytePerSecond), "iphlp"),
            "byte rate"
        );
        assert_eq!(
            class_of("label.score.gpu", Some(Unit::Ratio), "analytics"),
            "labels"
        );
    }

    /// Two series over one sealed 4 h block: a constant (CONST) and a walk (FOR64); every slot is counted once
    /// by codec and by class, and the covered seconds are the 1 s ticks.
    #[test]
    fn sealed_chunks_are_counted_by_codec_and_class() {
        let dir = TestDir::new("format-stats");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        crate::testutil::no_flush(&w);
        w.register_group(GroupId(1), "1s", 1_000_000)
            .expect("group");
        let t0 = Timestamp::from_secs(1_791_158_400); // 2026-10-05T00:00:00Z
        let temp = w
            .register_series(&desc("cpu.tctl", Unit::Celsius, 0.1), GroupId(1), t0)
            .expect("series");
        let busy = w
            .register_series(&desc("cpu.busy", Unit::Ratio, 0.001), GroupId(1), t0)
            .expect("series");
        let n = 600i64;
        for s in 0..=n {
            // The tick at 4 h seals the first block; only the first 600 ticks are in it.
            let tick = if s == n { 4 * 3600 } else { s };
            let frame = GroupFrame {
                group: GroupId(1),
                tick: Timestamp::from_secs(t0.micros() / 1_000_000 + tick),
                samples: vec![
                    (
                        temp,
                        Sample {
                            value: Some(45.0),
                            flags: SampleFlags::NONE,
                        },
                    ),
                    (
                        busy,
                        Sample {
                            value: Some(0.001 * ((s * 7919) % 300) as f64),
                            flags: SampleFlags::NONE,
                        },
                    ),
                ],
            };
            assert!(w.accept(&frame).expect("accept"));
        }
        let stats = format_stats(w.connection()).expect("stats");
        assert_eq!(stats.by_codec[Codec::Const as usize].samples, 600);
        assert_eq!(stats.by_codec[Codec::For64 as usize].samples, 600);
        assert_eq!(stats.by_class["temperature"].cost.samples, 600);
        assert_eq!(stats.by_class["temperature"].resolutions, vec![0.1]);
        assert_eq!(stats.by_class["utilisation and ratios"].series, 1);
        assert_eq!(stats.ticks.samples, 600);
        assert_eq!(stats.covered_seconds, 599);
        assert_eq!(stats.undecodable, 0);
        let per_sample = stats.raw_bytes_per_sample().expect("samples");
        assert!(per_sample > 0.0 && per_sample < 2.0, "{per_sample}");
    }

    /// N3R-F11 (BC-66): `valid_count` is a plain column outside the blob's CRC. Three chunks that claim `i64::MAX`
    /// valid samples count their slots, and the sums never overflow (overflow checks are on in release builds).
    #[test]
    fn stored_valid_counts_are_bounded_by_the_chunk() {
        let dir = TestDir::new("format-stats-counts");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        crate::testutil::no_flush(&w);
        w.register_group(GroupId(1), "1s", 1_000_000)
            .expect("group");
        let t0 = Timestamp::from_secs(1_791_158_400); // 2026-10-05T00:00:00Z
        let ids: Vec<_> = ["cpu.tctl", "cpu.tccd1", "cpu.tccd2"]
            .iter()
            .map(|m| {
                w.register_series(&desc(m, Unit::Celsius, 0.1), GroupId(1), t0)
                    .expect("series")
            })
            .collect();
        for tick in (0..600).chain([4 * 3600]) {
            let frame = GroupFrame {
                group: GroupId(1),
                tick: Timestamp::from_secs(t0.micros() / 1_000_000 + tick),
                samples: ids
                    .iter()
                    .map(|id| {
                        (
                            *id,
                            Sample {
                                value: Some(45.0),
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            };
            assert!(w.accept(&frame).expect("accept"));
        }
        w.connection()
            .execute("UPDATE raw_chunk SET valid_count = ?1", [i64::MAX])
            .expect("corrupt");
        let stats = format_stats(w.connection()).expect("stats");
        assert_eq!(stats.by_class["temperature"].cost.valid, 3 * 600);
    }
}
