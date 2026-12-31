//! Stage blob: the samples received since the previous stage commit (every 5 s of tick time, at 32,768 pending
//! samples or at a flush; [`crate::writer::StagePolicy`]), self-contained. Stage rows rebuild the open block: the
//! writer's at startup after a crash, and the readers' ([`crate::reader::open_block_from_stage`]). They are deleted
//! when their block is sealed.
//!
//! Envelope kind [`BlobKind::Stage`], format version [`VERSION`], codec byte 0. Payload: group count, then
//! per group in increasing group id: the id, the tick count `n`, the ticks (the first as an absolute
//! zigzag varint of microseconds UTC, then zigzag-varint deltas of deltas), the series count, and per series
//! in increasing series id: the id, the validity of its `n` samples, the valid values (the first absolute,
//! then zigzag-varint deltas) and the flag exceptions. Ticks must be strictly increasing. All arithmetic
//! wraps, so every i64 value round-trips.
//!
//! Format version 1 (M1b.20) appends the process section: per group in the same order, the group's process
//! ticks ([`crate::procs`]): their count, then per tick the tick (absolute, then deltas), the "other" bucket,
//! the row count and the rows. Every process tick must be one of the group's ticks in the same blob, and a
//! blob holds at most [`MAX_PROC_ROWS`] rows. Format version 2 (M8.13) adds each tick's foreground (0 or the
//! instance id of one of its rows) and, behind presence bit 8, each row's GPU engine use. Format version 3
//! (DEC-99 item 4) adds presence bit 16: the row's process is in a `perfy run` tree (no value follows). Format
//! version 4 (DEC-172) adds presence bit 32, set only with bit 16: that run is a RENDER run; the encoder writes
//! version 3 for a blob without such a row. The
//! decoder still accepts versions 0 (no process section), 1 (no foreground, no GPU values) and 2 (no `perfy
//! run` bit): stage rows are transient, but one written before the upgrade may remain until its block is
//! sealed.

use crate::bytes::{DecodeError, Reader, Writer};
use crate::chunk::ChunkSample;
use crate::envelope::{self, BlobKind, EnvelopeError};
use crate::procs::{self, ProcTick};
use crate::validity::{decode_flags, decode_validity, encode_flags, encode_validity};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use std::fmt;

/// Format version written by [`encode_stage`] for a blob without a process row in a RENDER run.
pub const VERSION: u8 = 3;
/// The format version written for a blob with a process row in a RENDER run (DEC-172: presence bit 32). The newest
/// version this build writes.
pub const RENDER_VERSION: u8 = 4;
/// Format versions accepted by [`decode_stage`].
pub const ACCEPTED_VERSIONS: [u8; 5] = [0, 1, 2, 3, 4];

/// Upper bounds, checked before any allocation. The writer commits at 32,768 pending samples by default and, while
/// commits fail, keeps at most half of [`MAX_SAMPLES`] ([`crate::writer::StagePolicy`]).
pub const MAX_GROUPS: usize = 1024;
pub const MAX_TICKS: usize = 1 << 16;
pub const MAX_SERIES: usize = 1 << 13;
pub const MAX_SAMPLES: usize = 1 << 20;
/// Process rows of one blob at most (30 s of 32 rows per second at 10 Hz would be 9,600).
pub const MAX_PROC_ROWS: usize = procs::MAX_STAGE_ROWS;

/// The samples of one series, one per tick of its group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSeries {
    pub id: SeriesId,
    pub samples: Vec<ChunkSample>,
}

/// The ticks of one group in this flush and the samples of its series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageGroup {
    pub group: GroupId,
    pub ticks: Vec<Timestamp>,
    pub series: Vec<StageSeries>,
    /// The process data of some of these ticks (format version 1).
    pub procs: Vec<ProcTick>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageError {
    Envelope(EnvelopeError),
    Decode(DecodeError),
    /// The content breaks a rule of the format (order, counts, limits).
    Invalid(&'static str),
}

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StageError::Envelope(e) => write!(f, "stage envelope: {e}"),
            StageError::Decode(e) => write!(f, "stage payload: {e}"),
            StageError::Invalid(what) => write!(f, "invalid stage content: {what}"),
        }
    }
}

impl std::error::Error for StageError {}

impl From<EnvelopeError> for StageError {
    fn from(e: EnvelopeError) -> Self {
        StageError::Envelope(e)
    }
}

impl From<DecodeError> for StageError {
    fn from(e: DecodeError) -> Self {
        StageError::Decode(e)
    }
}

fn strictly_increasing<T: PartialOrd>(items: impl IntoIterator<Item = T>) -> bool {
    let mut previous: Option<T> = None;
    for item in items {
        if previous.as_ref().is_some_and(|p| *p >= item) {
            return false;
        }
        previous = Some(item);
    }
    true
}

/// Checks the rules shared by the encoder and the decoder.
fn validate(groups: &[StageGroup]) -> Result<(), StageError> {
    if groups.len() > MAX_GROUPS {
        return Err(StageError::Invalid("too many groups"));
    }
    if !strictly_increasing(groups.iter().map(|g| g.group)) {
        return Err(StageError::Invalid(
            "groups not in strictly increasing id order",
        ));
    }
    let mut total = 0usize;
    let mut rows = 0usize;
    for g in groups {
        if g.ticks.len() > MAX_TICKS || g.series.len() > MAX_SERIES {
            return Err(StageError::Invalid("too many ticks or series in a group"));
        }
        if !strictly_increasing(g.ticks.iter().copied()) {
            return Err(StageError::Invalid("ticks not strictly increasing"));
        }
        if !strictly_increasing(g.series.iter().map(|s| s.id)) {
            return Err(StageError::Invalid(
                "series not in strictly increasing id order",
            ));
        }
        if g.series.iter().any(|s| s.samples.len() != g.ticks.len()) {
            return Err(StageError::Invalid(
                "a series does not have one sample per tick",
            ));
        }
        total = total.saturating_add(g.ticks.len().saturating_mul(g.series.len()));
        if total > MAX_SAMPLES {
            return Err(StageError::Invalid("too many samples in one stage blob"));
        }
        procs::valid_ticks(&g.procs).map_err(StageError::Invalid)?;
        if g.procs
            .iter()
            .any(|p| g.ticks.binary_search(&p.tick).is_err())
        {
            return Err(StageError::Invalid(
                "a process tick is not a tick of its group",
            ));
        }
        rows = rows.saturating_add(g.procs.iter().map(|p| p.rows.len()).sum());
        if rows > MAX_PROC_ROWS {
            return Err(StageError::Invalid(
                "too many process rows in one stage blob",
            ));
        }
    }
    Ok(())
}

/// Encodes the groups of one flush as a sealed stage blob.
pub fn encode_stage(groups: &[StageGroup]) -> Result<Vec<u8>, StageError> {
    validate(groups)?;
    let mut w = Writer::new();
    w.varint(groups.len() as u64);
    for g in groups {
        w.varint(u64::from(g.group.0));
        w.varint(g.ticks.len() as u64);
        let mut previous = 0i64;
        let mut previous_delta = 0i64;
        for (i, t) in g.ticks.iter().enumerate() {
            let t = t.micros();
            if i == 0 {
                w.zigzag(t);
            } else {
                let delta = t.wrapping_sub(previous);
                w.zigzag(delta.wrapping_sub(previous_delta));
                previous_delta = delta;
            }
            previous = t;
        }
        w.varint(g.series.len() as u64);
        for s in &g.series {
            w.varint(u64::from(s.id.0));
            let valid: Vec<bool> = s.samples.iter().map(|x| x.value.is_some()).collect();
            encode_validity(&valid, &mut w);
            let mut previous: Option<i64> = None;
            for v in s.samples.iter().filter_map(|x| x.value) {
                w.zigzag(previous.map_or(v, |p| v.wrapping_sub(p)));
                previous = Some(v);
            }
            let flags: Vec<SampleFlags> = s.samples.iter().map(|x| x.flags).collect();
            encode_flags(&flags, &mut w);
        }
    }
    for g in groups {
        procs::encode_stage_ticks(&g.procs, &mut w);
    }
    // The oldest version that holds the rows: version 3 unless a row is in a RENDER run (DEC-172).
    let render = groups
        .iter()
        .flat_map(|g| g.procs.iter())
        .flat_map(|t| t.rows.iter())
        .any(|r| r.in_run && r.run_render);
    let version = if render { RENDER_VERSION } else { VERSION };
    Ok(envelope::seal(BlobKind::Stage, version, 0, &w.into_vec()))
}

/// Verifies and decodes a stage blob.
pub fn decode_stage(blob: &[u8]) -> Result<Vec<StageGroup>, StageError> {
    let opened = envelope::open(blob, BlobKind::Stage, &ACCEPTED_VERSIONS)?;
    if opened.codec != 0 {
        return Err(StageError::Invalid("stage blobs use codec 0"));
    }
    let mut r = Reader::new(opened.payload);
    let group_count = r.count("stage groups", MAX_GROUPS as u64)?;
    let mut groups = Vec::with_capacity(group_count);
    let mut budget = MAX_SAMPLES;
    for _ in 0..group_count {
        let id =
            u16::try_from(r.varint()?).map_err(|_| StageError::Invalid("group id above u16"))?;
        let n = r.count("stage ticks", MAX_TICKS as u64)?;
        let mut ticks = Vec::with_capacity(n);
        let mut previous = 0i64;
        let mut previous_delta = 0i64;
        for i in 0..n {
            let t = if i == 0 {
                r.zigzag()?
            } else {
                let delta = previous_delta.wrapping_add(r.zigzag()?);
                previous_delta = delta;
                previous.wrapping_add(delta)
            };
            ticks.push(Timestamp::from_micros(t));
            previous = t;
        }
        let series_count = r.count("stage series", MAX_SERIES as u64)?;
        budget = budget
            .checked_sub(series_count.saturating_mul(n))
            .ok_or(StageError::Invalid("too many samples in one stage blob"))?;
        let mut series = Vec::with_capacity(series_count);
        for _ in 0..series_count {
            let sid = u32::try_from(r.varint()?)
                .map_err(|_| StageError::Invalid("series id above u32"))?;
            let valid = decode_validity(n, &mut r)?;
            let mut previous: Option<i64> = None;
            let mut values = Vec::with_capacity(n);
            for _ in 0..valid.iter().filter(|&&v| v).count() {
                let raw = r.zigzag()?;
                let v = previous.map_or(raw, |p| p.wrapping_add(raw));
                values.push(v);
                previous = Some(v);
            }
            let flags = decode_flags(n, &mut r)?;
            let mut values = values.into_iter();
            let samples = valid
                .into_iter()
                .zip(flags)
                .map(|(is_valid, flags)| ChunkSample {
                    value: if is_valid { values.next() } else { None },
                    flags,
                })
                .collect();
            series.push(StageSeries {
                id: SeriesId(sid),
                samples,
            });
        }
        groups.push(StageGroup {
            group: GroupId(id),
            ticks,
            series,
            procs: Vec::new(),
        });
    }
    if opened.version >= 1 {
        let mut budget = MAX_PROC_ROWS;
        for g in &mut groups {
            g.procs =
                procs::decode_stage_ticks(&mut r, g.ticks.len(), &mut budget, opened.version)?;
        }
    }
    r.finish()?;
    validate(&groups)?;
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::for64::tests::shaped;
    use perfy_testkit::{Rng, check};
    use std::path::Path;

    fn random_groups(rng: &mut Rng) -> Vec<StageGroup> {
        let mut groups = Vec::new();
        let mut gid = 0u16;
        for _ in 0..rng.below(4) {
            gid += 1 + rng.below(5) as u16;
            let n = rng.below(40) as usize;
            let mut t = rng.range_i64(-1_000_000_000_000, 4_000_000_000_000_000);
            let period = [1_000_000, 100_000, 5_000_000][rng.below(3) as usize];
            let ticks: Vec<Timestamp> = (0..n)
                .map(|_| {
                    // Jitter, occasional gaps, and now and then an extreme jump.
                    t += period + rng.range_i64(-period / 10, period / 10);
                    if rng.chance(0.05) {
                        t += period * rng.range_i64(2, 1000);
                    }
                    Timestamp::from_micros(t)
                })
                .collect();
            let mut sid = 0u32;
            let series = (0..rng.below(12))
                .map(|_| {
                    sid += 1 + rng.below(100) as u32;
                    let values = shaped(rng, n);
                    let invalid = [0.0, 0.1, 1.0][rng.below(3) as usize];
                    StageSeries {
                        id: SeriesId(sid),
                        samples: values
                            .into_iter()
                            .map(|v| ChunkSample {
                                value: (!rng.chance(invalid)).then_some(v),
                                flags: if rng.chance(0.05) {
                                    SampleFlags::LATE
                                } else {
                                    SampleFlags::NONE
                                },
                            })
                            .collect(),
                    }
                })
                .collect();
            // Process data on a random subset of the ticks.
            let mut procs = crate::procs::tests::random_ticks(rng, n);
            procs.iter_mut().zip(&ticks).for_each(|(p, t)| p.tick = *t);
            procs.retain(|_| rng.chance(0.5));
            groups.push(StageGroup {
                group: GroupId(gid),
                ticks,
                series,
                procs,
            });
        }
        groups
    }

    /// DEC-172: a stage blob with a row in a RENDER run is written at version 4 and reads back; one without keeps
    /// version 3; presence bit 32 without bit 16 is refused.
    #[test]
    fn a_render_run_row_is_staged_at_version_4() {
        let group = |render: bool| {
            let mut procs = crate::procs::tests::random_ticks(&mut Rng::new(7), 1);
            procs[0].tick = Timestamp::from_micros(1_000_000);
            procs[0].rows.truncate(1);
            procs[0].foreground = None;
            if let Some(r) = procs[0].rows.first_mut() {
                r.in_run = render;
                r.run_render = render;
            }
            vec![StageGroup {
                group: GroupId(1),
                ticks: vec![Timestamp::from_micros(1_000_000)],
                series: Vec::new(),
                procs,
            }]
        };
        let version = |b: &[u8]| {
            envelope::open(b, BlobKind::Stage, &ACCEPTED_VERSIONS)
                .map(|o| o.version)
                .ok()
        };
        let plain = encode_stage(&group(false)).expect("encode");
        assert_eq!(version(&plain), Some(VERSION));
        let render = encode_stage(&group(true)).expect("encode");
        assert_eq!(version(&render), Some(RENDER_VERSION));
        assert_eq!(decode_stage(&render).expect("decode"), group(true));
        let opened = envelope::open(&render, BlobKind::Stage, &ACCEPTED_VERSIONS).expect("open");
        let as_v3 = envelope::seal(BlobKind::Stage, VERSION, 0, opened.payload);
        assert_eq!(
            decode_stage(&as_v3),
            Err(StageError::Decode(DecodeError::Invalid(
                "unknown process row presence bits"
            ))),
            "bit 32 is unknown in version 3"
        );
    }
    #[test]
    fn stage_blobs_round_trip() {
        check("stage-round-trip", 10_000, |rng, _| {
            let groups = random_groups(rng);
            let blob = encode_stage(&groups).map_err(|e| e.to_string())?;
            let back = decode_stage(&blob).map_err(|e| e.to_string())?;
            if back == groups {
                Ok(())
            } else {
                Err("groups differ after a round trip".into())
            }
        });
    }

    fn sample(value: Option<i64>, flags: SampleFlags) -> ChunkSample {
        ChunkSample { value, flags }
    }

    fn fixed_v0() -> Vec<StageGroup> {
        vec![StageGroup {
            group: GroupId(3),
            ticks: [1_000_000, 2_000_000, 3_000_000, 4_500_000]
                .map(Timestamp::from_micros)
                .to_vec(),
            series: vec![
                StageSeries {
                    id: SeriesId(7),
                    samples: vec![
                        sample(Some(500), SampleFlags::NONE),
                        sample(Some(498), SampleFlags::NONE),
                        sample(None, SampleFlags::SOURCE_ERROR),
                        sample(Some(510), SampleFlags::LATE),
                    ],
                },
                StageSeries {
                    id: SeriesId(9),
                    samples: vec![sample(Some(-1), SampleFlags::NONE); 4],
                },
            ],
            procs: Vec::new(),
        }]
    }

    /// The bytes of a hex dump written by `perfy_testkit::golden::hex_dump`.
    fn from_hex_dump(text: &str) -> Vec<u8> {
        text.lines()
            .flat_map(|line| line.split_whitespace().skip(1))
            .map(|b| u8::from_str_radix(b, 16).expect("hex byte"))
            .collect()
    }

    /// Version 0 blobs (written before M1b.20, without a process section) still decode.
    #[test]
    fn version_0_blobs_still_decode() {
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stage-v0.hex");
        let text = std::fs::read_to_string(golden).expect("the version 0 fixture");
        assert_eq!(
            decode_stage(&from_hex_dump(&text)).expect("decode"),
            fixed_v0()
        );
    }

    /// One small fixed flush with process rows (the version 1 fixture).
    fn fixed_v1() -> Vec<StageGroup> {
        let mut groups = fixed_v0();
        groups[0].procs = vec![ProcTick {
            tick: Timestamp::from_micros(2_000_000),
            other: crate::procs::ProcOther {
                processes: 250,
                cpu_time: 3_000_000,
                private_bytes: 900,
                io_bytes: 4,
            },
            rows: vec![
                crate::procs::ProcRow {
                    instance: 3,
                    cpu_time: Some(9_843_750),
                    working_set: 120,
                    private_bytes: 100,
                    io_read: Some(16),
                    io_write: None,
                    gpu: None,
                    in_run: false,
                    run_render: false,
                },
                crate::procs::ProcRow {
                    instance: 8,
                    cpu_time: None,
                    working_set: 4,
                    private_bytes: 2,
                    io_read: None,
                    io_write: None,
                    gpu: None,
                    in_run: false,
                    run_render: false,
                },
            ],
            foreground: None,
        }];
        groups
    }

    /// Version 1 blobs (written before M8.13, without foreground and GPU values) still decode.
    #[test]
    fn version_1_blobs_still_decode() {
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stage-v1.hex");
        let text = std::fs::read_to_string(golden).expect("the version 1 fixture");
        assert_eq!(
            decode_stage(&from_hex_dump(&text)).expect("decode"),
            fixed_v1()
        );
    }

    /// [`fixed_v1`] with GPU use on one row and the other row as the foreground (format version 2).
    fn fixed_v2() -> Vec<StageGroup> {
        let mut groups = fixed_v1();
        groups[0].procs[0].rows[0].gpu = Some([412, 0, 37]);
        groups[0].procs[0].foreground = Some(8);
        groups
    }

    /// Version 2 blobs (written before DEC-99 item 4) still decode, with no process in a run.
    #[test]
    fn version_2_blobs_still_decode() {
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stage-v2.hex");
        let text = std::fs::read_to_string(golden).expect("the version 2 fixture");
        assert_eq!(
            decode_stage(&from_hex_dump(&text)).expect("decode"),
            fixed_v2()
        );
    }

    /// [`fixed_v2`] with the foreground's process in a `perfy run` tree; the layout must never change for format
    /// version 3.
    #[test]
    fn layout_is_stable() {
        let mut groups = fixed_v2();
        groups[0].procs[0].rows[1].in_run = true;
        let blob = encode_stage(&groups).expect("encode");
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stage-v3.hex");
        perfy_testkit::golden::assert_bytes(&golden, &blob);
        assert_eq!(decode_stage(&blob).expect("decode"), groups);
    }

    #[test]
    fn rule_violations_are_refused_by_the_encoder() {
        let group = |id: u16, ticks: &[i64], samples: usize| StageGroup {
            group: GroupId(id),
            ticks: ticks.iter().copied().map(Timestamp::from_micros).collect(),
            series: vec![StageSeries {
                id: SeriesId(1),
                samples: vec![sample(Some(1), SampleFlags::NONE); samples],
            }],
            procs: Vec::new(),
        };
        assert!(encode_stage(&[group(1, &[1, 2], 2)]).is_ok());
        assert_eq!(
            encode_stage(&[group(1, &[2, 2], 2)]),
            Err(StageError::Invalid("ticks not strictly increasing")),
            "repeated tick"
        );
        assert_eq!(
            encode_stage(&[group(1, &[3, 2], 2)]),
            Err(StageError::Invalid("ticks not strictly increasing")),
            "backward tick"
        );
        assert_eq!(
            encode_stage(&[group(1, &[1, 2], 3)]),
            Err(StageError::Invalid(
                "a series does not have one sample per tick"
            )),
            "sample count"
        );
        assert_eq!(
            encode_stage(&[group(2, &[1], 1), group(1, &[1], 1)]),
            Err(StageError::Invalid(
                "groups not in strictly increasing id order"
            )),
            "group order"
        );
        let mut twice = group(1, &[1], 1);
        twice.series.push(twice.series[0].clone());
        assert_eq!(
            encode_stage(&[twice]),
            Err(StageError::Invalid(
                "series not in strictly increasing id order"
            )),
            "duplicate series"
        );
        let proc_tick = |t: i64| ProcTick {
            tick: Timestamp::from_micros(t),
            other: crate::procs::ProcOther::default(),
            rows: Vec::new(),
            foreground: None,
        };
        let mut with_procs = group(1, &[1, 2], 2);
        with_procs.procs = vec![proc_tick(2)];
        assert!(encode_stage(std::slice::from_ref(&with_procs)).is_ok());
        with_procs.procs = vec![proc_tick(3)];
        assert_eq!(
            encode_stage(std::slice::from_ref(&with_procs)),
            Err(StageError::Invalid(
                "a process tick is not a tick of its group"
            )),
            "a process tick outside the group's ticks"
        );
        with_procs.procs = vec![proc_tick(2), proc_tick(1)];
        assert_eq!(
            encode_stage(&[with_procs]),
            Err(StageError::Invalid("process ticks not strictly increasing")),
            "process tick order"
        );
    }

    fn sealed(payload: &[u8]) -> Vec<u8> {
        envelope::seal(BlobKind::Stage, VERSION, 0, payload)
    }

    #[test]
    fn hostile_payloads_are_refused_before_allocating() {
        // One group with the maximum tick count and series count claims 2^29 samples: refused.
        let mut w = Writer::new();
        w.varint(1);
        w.varint(1);
        w.varint(MAX_TICKS as u64);
        for _ in 0..MAX_TICKS {
            w.zigzag(1);
        }
        w.varint(MAX_SERIES as u64);
        assert_eq!(
            decode_stage(&sealed(&w.into_vec())),
            Err(StageError::Invalid("too many samples in one stage blob"))
        );
        // A decoded blob must also satisfy the ordering rules (ticks 5 then 3).
        let mut w = Writer::new();
        w.varint(1);
        w.varint(1);
        w.varint(2);
        w.zigzag(5);
        w.zigzag(-2);
        w.varint(0);
        assert!(decode_stage(&sealed(&w.into_vec())).is_err());
        // Wrong codec byte, wrong kind, trailing bytes.
        assert!(decode_stage(&envelope::seal(BlobKind::Stage, VERSION, 1, &[0])).is_err());
        assert!(decode_stage(&envelope::seal(BlobKind::Chunk, VERSION, 0, &[0])).is_err());
        assert!(decode_stage(&sealed(&[0, 0])).is_err());
    }

    /// SG4-F01 (BC-66): a stage blob whose first process row has the instance delta `u64::MAX` (zigzag
    /// `i64::MIN`) is refused as invalid, never a panic (at writer start the row is quarantined).
    #[test]
    fn an_instance_id_of_i64_min_is_refused_without_a_panic() {
        let blob = |instance: i64| {
            let mut w = Writer::new();
            w.varint(1); // groups
            w.varint(1); // group id
            w.varint(1); // ticks
            w.zigzag(1_000_000);
            w.varint(0); // series
            procs::encode_stage_ticks(
                &[ProcTick {
                    tick: Timestamp::from_micros(1_000_000),
                    other: procs::ProcOther::default(),
                    rows: vec![procs::ProcRow {
                        instance,
                        cpu_time: None,
                        working_set: 0,
                        private_bytes: 0,
                        io_read: None,
                        io_write: None,
                        gpu: None,
                        in_run: false,
                        run_render: false,
                    }],
                    foreground: None,
                }],
                &mut w,
            );
            sealed(&w.into_vec())
        };
        assert!(decode_stage(&blob(1)).is_ok());
        assert!(matches!(
            decode_stage(&blob(i64::MIN)),
            Err(StageError::Invalid(_))
        ));
    }

    /// Arbitrary payloads under every accepted format version (item 526: only [`VERSION`] before, BC-3428).
    #[test]
    fn arbitrary_payloads_never_panic() {
        check("stage-arbitrary-payload", 100_000, |rng, _| {
            let len = rng.below(48) as usize;
            let mut payload = rng.bytes(len);
            // Keep the counts small often enough to reach the inner decoders.
            for b in payload.iter_mut().take(4) {
                if rng.chance(0.7) {
                    *b %= 8;
                }
            }
            let version = ACCEPTED_VERSIONS[rng.below(ACCEPTED_VERSIONS.len() as u64) as usize];
            let _ = decode_stage(&envelope::seal(BlobKind::Stage, version, 0, &payload));
            Ok(())
        });
    }

    /// Valid stage payloads to mutate, from random groups, each with the format version [`encode_stage`] wrote for
    /// it: [`VERSION`], or [`RENDER_VERSION`] for a blob with a process row in a RENDER run.
    fn stage_pool() -> Vec<(u8, Vec<u8>)> {
        let mut rng = Rng::new(0x5634_f14a);
        (0..64)
            .filter_map(|_| {
                let blob = encode_stage(&random_groups(&mut rng)).ok()?;
                let opened = envelope::open(&blob, BlobKind::Stage, &ACCEPTED_VERSIONS).ok()?;
                Some((opened.version, opened.payload.to_vec()))
            })
            .collect()
    }

    /// What a mutation campaign did, per accepted format version (in the order of [`ACCEPTED_VERSIONS`]): the blobs
    /// decoded and those refused.
    #[derive(Debug, Default)]
    struct Outcomes {
        decoded: [u64; ACCEPTED_VERSIONS.len()],
        refused: [u64; ACCEPTED_VERSIONS.len()],
    }

    impl Outcomes {
        fn decoded(&self) -> u64 {
            self.decoded.iter().sum()
        }

        fn refused(&self) -> u64 {
            self.refused.iter().sum()
        }
    }

    /// Mutates valid stage blobs `cases` times ([`crate::procs::tests::mutate`]: extreme varints included), each
    /// read at the version it was written at, or for a tenth at any accepted version (an older one has no process
    /// sections, or no GPU values and foreground; an earlier one than written refuses the newer presence bits).
    /// A panic fails the case with its replay seed.
    fn stage_campaign(name: &str, cases: u64) -> Outcomes {
        let pool = stage_pool();
        let mut outcomes = Outcomes::default();
        check(name, cases, |rng, _| {
            let (written, payload) = &pool[rng.below(pool.len() as u64) as usize];
            // Drawn from the list by its length, so that a version added later is drawn too (item 526: versions 2
            // and 4 were never drawn, BC-3428).
            let at = if rng.chance(0.1) {
                rng.below(ACCEPTED_VERSIONS.len() as u64) as usize
            } else {
                ACCEPTED_VERSIONS
                    .iter()
                    .position(|v| v == written)
                    .ok_or_else(|| format!("the pool wrote version {written}"))?
            };
            let mutated = crate::procs::tests::mutate(rng, payload);
            let blob = envelope::seal(BlobKind::Stage, ACCEPTED_VERSIONS[at], 0, &mutated);
            match std::panic::catch_unwind(|| decode_stage(&blob)) {
                Ok(Ok(_)) => outcomes.decoded[at] += 1,
                Ok(Err(_)) => outcomes.refused[at] += 1,
                Err(_) => return Err("the decoder panicked".to_owned()),
            }
            Ok(())
        });
        outcomes
    }

    /// SG4-F14: mutated valid stage blobs never make the decoder panic; the guard keeps the campaign from
    /// holding vacuously, and from leaving out a format version: each accepted one reads blobs, and the versions
    /// [`encode_stage`] writes, the RENDER one included, decode some of them.
    #[test]
    fn mutated_blobs_never_panic() {
        let outcomes = stage_campaign("stage-mutation", 100_000);
        // BC-3412: one replayed case is decoded or refused once.
        if perfy_testkit::prop::whole_campaigns() {
            let (decoded, refused) = (outcomes.decoded(), outcomes.refused());
            assert!(decoded > 1_000, "{decoded} decoded");
            assert!(refused > 10_000, "{refused} refused");
            let read = |at: usize| outcomes.decoded[at] + outcomes.refused[at];
            let written = |v: u8| {
                ACCEPTED_VERSIONS
                    .iter()
                    .position(|a| *a == v)
                    .map_or(0, |at| outcomes.decoded[at])
            };
            assert!(
                (0..ACCEPTED_VERSIONS.len()).all(|at| read(at) > 0)
                    && written(VERSION) > 0
                    && written(RENDER_VERSION) > 0,
                "{outcomes:?}"
            );
        }
    }

    #[test]
    fn slow_mutated_blobs_never_panic_in_a_million_cases() {
        let outcomes = stage_campaign("stage-mutation-slow", 1_000_000);
        if perfy_testkit::prop::whole_campaigns() {
            let (decoded, refused) = (outcomes.decoded(), outcomes.refused());
            assert!(decoded > 10_000 && refused > 100_000, "{decoded} {refused}");
        }
    }
}
