//! Process data in the store (storage.md §4, §5, §7): the quantized form of a tick's process rows, its section
//! in the stage blob (format version 1 and later) and the `proc_block` blob written at seal.
//!
//! A row names its instance by the `proc_instance` id the writer gives it ([`crate::proc_catalogue`]); the
//! instance row (PID, CreateTime, image, parent) is committed in the same transaction as the first stage row or
//! seal that holds one of its rows, so committed rows never name an unknown instance. Values are quantized at
//! the resolution table of storage.md §9: CPU time exact in 100 ns units, working set and private bytes in MiB,
//! I/O read and write bytes in KiB (round half up, saturating), GPU engine use per class (3D, Compute, Video
//! Codec) at 0.1 % (M8.13; absent without GPU data). Deltas that the provider could not compute (RESET) are
//! absent. A tick may name its foreground row (M8.13). A row says whether its process is in the tree of an
//! open `perfy run` (DEC-99 item 4; stage format version 3, process blob version 2), and whether that run is a
//! RENDER run (DEC-172; stage format version 4, process blob version 4, whose `perfy run` column holds 0, 1 or 2
//! for no run, a BUILD run and a RENDER run; the encoder writes version 3 for a block without a RENDER run).
//!
//! Process blob (envelope kind 5, format version 3 since PROC-CODEC, codec byte 0), one per sample group and
//! block. Version 3 has the header of version 2 (below), with every column in the codecs of [`crate::pcol`],
//! then the instances in segments, each of the instances whose rows one encoder walk holds
//! ([`ENCODE_BATCH_ROWS`], or one larger instance): the segment's instance count K, the column of their K row
//! counts, then one column per field over every row of the segment, instance after instance (rows in tick
//! order): the tick gaps (tick index + 1 for an instance's first row, then the difference to its previous
//! row; at least 1), the CPU time (validity, then the present values), working set, private bytes, I/O read
//! and write (validity, then the present values), the GPU engine use (one validity, then the 3D, Compute and
//! Video Codec columns of the present values) and the `perfy run` column. Long columns of many processes
//! leave far less per-column overhead than the short per-instance columns of version 2, whose layout follows.
//!
//! Process blob version 2 (codec byte 0): the tick
//! count T; the tick column (µs UTC, strictly increasing); the "other" bucket as four columns of T values
//! (processes, CPU time, private MiB, I/O KiB); version 1: the foreground column (T values, the instance id of
//! the tick's foreground row or 0); the instance count I and the instance-id column (strictly increasing); then
//! per instance its row count, the column of its tick indexes (strictly increasing, below T), the CPU time
//! (validity, then the column of present values), working set and private bytes (columns), I/O read and write
//! (validity, then the present values), and in version 1 the GPU engine use (one validity, then the columns of
//! present 3D, Compute and Video Codec values), and in version 2 the `perfy run` column (one value per row, 0
//! or 1). Version 0 blocks (before M8.13) still decode: no foreground, no GPU values; version 1 blocks (before
//! DEC-99 item 4): no process in a run. A column is a codec byte and values encoded by
//! [`for64::encode`] (EMPTY, CONST, RLE or FOR64). Every count is capped before allocation; a tick holds at most
//! [`MAX_ROWS`] rows; trailing bytes are rejected.

use crate::bytes::{DecodeError, Reader, Writer};
use crate::envelope::{self, BlobKind, EnvelopeError};
use crate::for64::{self, Codec};
use crate::pcol;
use crate::validity::{decode_validity, encode_validity};
use perfy_model::process::{Activity, GpuUse, MAX_ROWS, OtherBucket, ProcessRow};
use perfy_model::time::Timestamp;
use std::fmt;

/// Format version of the process blob written by [`encode_proc_block`] for a block without a row in a RENDER run.
pub const BLOCK_VERSION: u8 = 3;
/// Format versions [`decode_proc_block`] accepts (0: before M8.13, without foreground and GPU values).
pub const BLOCK_VERSIONS: [u8; 5] = [0, 1, 2, 3, 4];
/// The process blob version written for a block with a row in a RENDER run (DEC-172): its `perfy run` column may
/// hold 2. The newest version this build writes.
pub const BLOCK_RENDER_VERSION: u8 = 4;
/// One LSB of GPU engine use: 0.1 % (storage.md §9, ratios); 1000 is a busy engine.
pub const GPU_LSB_PER_UNIT: i64 = 1000;
/// One LSB of working set and private bytes: 1 MiB (storage.md §9, memory).
pub const MEMORY_LSB_B: u64 = 1 << 20;
/// One LSB of I/O bytes: 1 KiB (storage.md §9, byte rates).
pub const IO_LSB_B: u64 = 1 << 10;
/// Ticks of one process blob at most (a day at 10 Hz).
pub const MAX_BLOCK_TICKS: usize = 1 << 20;
/// Rows of one process blob at most (a 4 h block at 1 Hz holds at most 345,600).
pub const MAX_BLOCK_ROWS: usize = 1 << 22;
/// Rows of one version 3 segment at most: the cap of its GPU validity column. The encoder never writes more: a
/// segment holds instances up to [`ENCODE_BATCH_ROWS`] rows, or one instance alone, which has at most one row
/// per tick ([`MAX_BLOCK_TICKS`]).
pub const MAX_SEGMENT_ROWS: usize = crate::validity::MAX_CHUNK_SAMPLES;
const _: () = assert!(ENCODE_BATCH_ROWS <= MAX_SEGMENT_ROWS && MAX_BLOCK_TICKS <= MAX_SEGMENT_ROWS);
/// Process rows of one stage blob at most.
pub const MAX_STAGE_ROWS: usize = 1 << 18;
/// Longest image name stored, in UTF-8 bytes (Windows file names have at most 255 UTF-16 units).
pub const MAX_IMAGE_BYTES: usize = 1024;
/// While IDLE, process rows are stored on this UTC grid only (storage.md §5, analytics.md §8 a).
pub const IDLE_GRID_US: i64 = 10_000_000;

/// Whether the process rows of `tick` are stored: every tick unless the idle gate said IDLE, then on the
/// 10 s grid only.
pub fn keeps(activity: Activity, tick: Timestamp) -> bool {
    activity != Activity::Idle || tick.micros().rem_euclid(IDLE_GRID_US) == 0
}

/// One stored process row: the instance id and the quantized values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcRow {
    pub instance: i64,
    /// 100 ns units.
    pub cpu_time: Option<i64>,
    /// MiB.
    pub working_set: i64,
    /// MiB.
    pub private_bytes: i64,
    /// KiB.
    pub io_read: Option<i64>,
    /// KiB.
    pub io_write: Option<i64>,
    /// GPU engine use: 3D, Compute and Video Codec in 0.1 % (0 to [`GPU_LSB_PER_UNIT`]).
    pub gpu: Option<[i64; 3]>,
    /// In the process tree of an open `perfy run` (DEC-99 item 4).
    pub in_run: bool,
    /// That run is a `perfy run --workload render` (DEC-172); only with `in_run`.
    pub run_render: bool,
}

/// The processes outside the stored rows, quantized like the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcOther {
    pub processes: i64,
    /// 100 ns units.
    pub cpu_time: i64,
    /// MiB.
    pub private_bytes: i64,
    /// KiB.
    pub io_bytes: i64,
}

/// The stored process data of one tick: rows ordered by instance id, each instance once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcTick {
    pub tick: Timestamp,
    pub other: ProcOther,
    pub rows: Vec<ProcRow>,
    /// The instance id of the foreground row, one of `rows`.
    pub foreground: Option<i64>,
}

/// Bytes to LSBs of `lsb` bytes, rounded half up.
pub fn quantize_bytes(bytes: u64, lsb: u64) -> i64 {
    let q = bytes / lsb + u64::from(bytes % lsb >= lsb.div_ceil(2));
    i64::try_from(q).unwrap_or(i64::MAX)
}

/// A fraction 0-1 in LSBs of 0.1 %, rounded half up and clamped (a value that is not a number is 0).
pub fn quantize_ratio(v: f64) -> i64 {
    if v.is_nan() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * GPU_LSB_PER_UNIT as f64).round() as i64
}

/// The quantized GPU engine use of a provider row.
pub fn quantize_gpu(gpu: &GpuUse) -> [i64; 3] {
    [
        quantize_ratio(gpu.util_3d),
        quantize_ratio(gpu.util_compute),
        quantize_ratio(gpu.util_video_codec),
    ]
}

/// The quantized values of a provider row, for instance `instance`. A negative CPU delta is not a delta.
pub fn quantize_row(row: &ProcessRow, instance: i64) -> ProcRow {
    ProcRow {
        instance,
        cpu_time: row.cpu_time.filter(|t| *t >= 0),
        working_set: quantize_bytes(row.working_set, MEMORY_LSB_B),
        private_bytes: quantize_bytes(row.private_bytes, MEMORY_LSB_B),
        io_read: row.io_read_bytes.map(|b| quantize_bytes(b, IO_LSB_B)),
        io_write: row.io_write_bytes.map(|b| quantize_bytes(b, IO_LSB_B)),
        gpu: row.gpu.as_ref().map(quantize_gpu),
        in_run: row.in_run,
        run_render: row.in_run && row.run_render,
    }
}

/// The quantized "other" bucket.
pub fn quantize_other(other: &OtherBucket) -> ProcOther {
    ProcOther {
        processes: i64::from(other.processes),
        cpu_time: other.cpu_time.max(0),
        private_bytes: quantize_bytes(other.private_bytes, MEMORY_LSB_B),
        io_bytes: quantize_bytes(other.io_bytes, IO_LSB_B),
    }
}

/// An image name cut to [`MAX_IMAGE_BYTES`] at a character boundary.
pub fn bounded_image(name: &str) -> &str {
    if name.len() <= MAX_IMAGE_BYTES {
        return name;
    }
    let mut end = MAX_IMAGE_BYTES;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Checks the rules of one tick's rows: at most [`MAX_ROWS`], instance ids strictly increasing and positive,
/// values non-negative, GPU values at most [`GPU_LSB_PER_UNIT`], and a foreground that is one of the rows.
pub fn valid_tick(t: &ProcTick) -> Result<(), &'static str> {
    if t.rows.len() > MAX_ROWS {
        return Err("too many process rows in one tick");
    }
    if t.rows.windows(2).any(|w| w[0].instance >= w[1].instance) {
        return Err("process rows not in strictly increasing instance order");
    }
    let o = t.other;
    if o.processes < 0 || o.cpu_time < 0 || o.private_bytes < 0 || o.io_bytes < 0 {
        return Err("negative value in the other bucket");
    }
    for r in &t.rows {
        // Instance ids are positive, compared without arithmetic: `instance - 1` overflowed (a panic with the
        // release profile's overflow checks) on a decoded `i64::MIN` (SG4-F01, BC-66).
        if r.instance < 1 {
            return Err("negative value or instance id in a process row");
        }
        let values = [
            r.cpu_time,
            Some(r.working_set),
            Some(r.private_bytes),
            r.io_read,
            r.io_write,
        ];
        if values.iter().flatten().any(|v| *v < 0) {
            return Err("negative value or instance id in a process row");
        }
        if r.gpu
            .is_some_and(|g| g.iter().any(|v| !(0..=GPU_LSB_PER_UNIT).contains(v)))
        {
            return Err("GPU engine use outside 0 to 100 % in a process row");
        }
    }
    if t.foreground
        .is_some_and(|f| !t.rows.iter().any(|r| r.instance == f))
    {
        return Err("the foreground is not one of the tick's rows");
    }
    Ok(())
}

/// Checks a sequence of ticks: each valid and the ticks strictly increasing.
pub fn valid_ticks(ticks: &[ProcTick]) -> Result<(), &'static str> {
    if ticks.windows(2).any(|w| w[0].tick >= w[1].tick) {
        return Err("process ticks not strictly increasing");
    }
    ticks.iter().try_for_each(valid_tick)
}

const HAS_CPU: u8 = 1;
const HAS_READ: u8 = 2;
const HAS_WRITE: u8 = 4;
/// Stage format version 2 (M8.13): the row carries its GPU engine use.
const HAS_GPU: u8 = 8;
/// Stage format version 3 (DEC-99 item 4): the row's process is in a `perfy run` tree (no value follows).
const IN_RUN: u8 = 16;
/// Stage format version 4 (DEC-172): the row's `perfy run` is a RENDER run (only with [`IN_RUN`]).
const RUN_RENDER: u8 = 32;
/// The first stage format version with GPU values and the foreground.
pub(crate) const STAGE_GPU_VERSION: u8 = 2;
/// The first stage format version with the `perfy run` bit.
pub(crate) const STAGE_RUN_VERSION: u8 = 3;
/// The first stage format version with the RENDER run bit.
pub(crate) const STAGE_RENDER_VERSION: u8 = crate::stage::RENDER_VERSION;

/// Appends the process section of one stage group (stage format version 3): tick count, then per tick the
/// tick (absolute for the first, then the delta), the other bucket, the foreground (0 or its instance id),
/// the row count and the rows (instance delta, presence bits with the `perfy run` bit, values).
pub(crate) fn encode_stage_ticks(ticks: &[ProcTick], w: &mut Writer) {
    w.varint(ticks.len() as u64);
    let mut previous: Option<i64> = None;
    for t in ticks {
        let micros = t.tick.micros();
        w.zigzag(previous.map_or(micros, |p| micros.wrapping_sub(p)));
        previous = Some(micros);
        for v in [
            t.other.processes,
            t.other.cpu_time,
            t.other.private_bytes,
            t.other.io_bytes,
        ] {
            w.zigzag(v);
        }
        w.zigzag(t.foreground.unwrap_or(0));
        w.varint(t.rows.len() as u64);
        let mut instance = 0i64;
        for r in &t.rows {
            w.zigzag(r.instance.wrapping_sub(instance));
            instance = r.instance;
            let bits = (if r.cpu_time.is_some() { HAS_CPU } else { 0 })
                | (if r.io_read.is_some() { HAS_READ } else { 0 })
                | (if r.io_write.is_some() { HAS_WRITE } else { 0 })
                | (if r.gpu.is_some() { HAS_GPU } else { 0 })
                | (if r.in_run { IN_RUN } else { 0 })
                | (if r.in_run && r.run_render {
                    RUN_RENDER
                } else {
                    0
                });
            w.u8(bits);
            for v in [
                r.cpu_time,
                Some(r.working_set),
                Some(r.private_bytes),
                r.io_read,
                r.io_write,
            ]
            .into_iter()
            .flatten()
            .chain(r.gpu.into_iter().flatten())
            {
                w.zigzag(v);
            }
        }
    }
}

/// Reads one stage group's process section of stage format `version` (1 to [`STAGE_RENDER_VERSION`]); `budget` is the
/// number of rows still allowed in the blob.
pub(crate) fn decode_stage_ticks(
    r: &mut Reader,
    max_ticks: usize,
    budget: &mut usize,
    version: u8,
) -> Result<Vec<ProcTick>, DecodeError> {
    let with_gpu = version >= STAGE_GPU_VERSION;
    let known = HAS_CPU
        | HAS_READ
        | HAS_WRITE
        | if with_gpu { HAS_GPU } else { 0 }
        | if version >= STAGE_RUN_VERSION {
            IN_RUN
        } else {
            0
        }
        | if version >= STAGE_RENDER_VERSION {
            RUN_RENDER
        } else {
            0
        };
    let n = r.count("stage process ticks", max_ticks as u64)?;
    let mut ticks = Vec::with_capacity(n);
    let mut previous: Option<i64> = None;
    for _ in 0..n {
        let raw = r.zigzag()?;
        let micros = previous.map_or(raw, |p| p.wrapping_add(raw));
        previous = Some(micros);
        let other = ProcOther {
            processes: r.zigzag()?,
            cpu_time: r.zigzag()?,
            private_bytes: r.zigzag()?,
            io_bytes: r.zigzag()?,
        };
        let foreground = if with_gpu {
            Some(r.zigzag()?).filter(|f| *f != 0)
        } else {
            None
        };
        let count = r.count("process rows of a tick", MAX_ROWS as u64)?;
        *budget = budget.checked_sub(count).ok_or(DecodeError::Invalid(
            "too many process rows in one stage blob",
        ))?;
        let mut rows = Vec::with_capacity(count);
        let mut instance = 0i64;
        for _ in 0..count {
            instance = instance.wrapping_add(r.zigzag()?);
            let bits = r.u8()?;
            if bits & !known != 0 {
                return Err(DecodeError::Invalid("unknown process row presence bits"));
            }
            if bits & RUN_RENDER != 0 && bits & IN_RUN == 0 {
                return Err(DecodeError::Invalid("a RENDER run bit without the run bit"));
            }
            let optional = |bit: u8, r: &mut Reader| -> Result<Option<i64>, DecodeError> {
                if bits & bit != 0 {
                    r.zigzag().map(Some)
                } else {
                    Ok(None)
                }
            };
            let cpu_time = optional(HAS_CPU, r)?;
            let working_set = r.zigzag()?;
            let private_bytes = r.zigzag()?;
            let io_read = optional(HAS_READ, r)?;
            let io_write = optional(HAS_WRITE, r)?;
            let gpu = if bits & HAS_GPU != 0 {
                Some([r.zigzag()?, r.zigzag()?, r.zigzag()?])
            } else {
                None
            };
            rows.push(ProcRow {
                instance,
                cpu_time,
                working_set,
                private_bytes,
                io_read,
                io_write,
                gpu,
                in_run: bits & IN_RUN != 0,
                run_render: bits & RUN_RENDER != 0,
            });
        }
        ticks.push(ProcTick {
            tick: Timestamp::from_micros(micros),
            other,
            rows,
            foreground,
        });
    }
    Ok(ticks)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcBlockError {
    Envelope(EnvelopeError),
    Decode(DecodeError),
    UnknownCodec(u8),
    /// The content breaks a rule of the format.
    Invalid(&'static str),
}

impl fmt::Display for ProcBlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcBlockError::Envelope(e) => write!(f, "process blob envelope: {e}"),
            ProcBlockError::Decode(e) => write!(f, "process blob payload: {e}"),
            ProcBlockError::UnknownCodec(c) => write!(f, "process blob: unknown column codec {c}"),
            ProcBlockError::Invalid(what) => write!(f, "invalid process blob: {what}"),
        }
    }
}

impl std::error::Error for ProcBlockError {}

impl From<EnvelopeError> for ProcBlockError {
    fn from(e: EnvelopeError) -> Self {
        ProcBlockError::Envelope(e)
    }
}

impl From<DecodeError> for ProcBlockError {
    fn from(e: DecodeError) -> Self {
        ProcBlockError::Decode(e)
    }
}

#[cfg(test)]
fn put_column(w: &mut Writer, values: &[i64]) {
    let (codec, bytes) = for64::encode(values);
    w.u8(codec as u8);
    w.bytes(&bytes);
}

fn get_column(r: &mut Reader, n: usize) -> Result<Vec<i64>, ProcBlockError> {
    let byte = r.u8()?;
    let codec = Codec::from_byte(byte).ok_or(ProcBlockError::UnknownCodec(byte))?;
    let values = for64::decode(codec, n, r)?;
    if values.len() != n {
        return Err(ProcBlockError::Invalid("column length"));
    }
    Ok(values)
}

#[cfg(test)]
fn put_optional(w: &mut Writer, values: &[Option<i64>]) {
    let valid: Vec<bool> = values.iter().map(Option::is_some).collect();
    encode_validity(&valid, w);
    let present: Vec<i64> = values.iter().flatten().copied().collect();
    put_column(w, &present);
}

fn get_optional(r: &mut Reader, n: usize) -> Result<Vec<Option<i64>>, ProcBlockError> {
    let valid = decode_validity(n, r)?;
    let present = get_column(r, valid.iter().filter(|v| **v).count())?;
    let mut present = present.into_iter();
    Ok(valid
        .into_iter()
        .map(|v| if v { present.next() } else { None })
        .collect())
}

/// One instance's rows in a block, in tick order.
#[derive(Default)]
struct InstanceRows {
    ticks: Vec<i64>,
    cpu: Vec<Option<i64>>,
    working_set: Vec<i64>,
    private: Vec<i64>,
    read: Vec<Option<i64>>,
    write: Vec<Option<i64>>,
    gpu: Vec<Option<[i64; 3]>>,
    in_run: Vec<i64>,
}

/// Process ticks that can be walked several times, in tick order (V5: the open block keeps them packed, and
/// the encoder walks them once per batch of instances instead of holding every row unpacked).
pub trait ProcTicks {
    /// Calls `f` with each tick, in order. An error (ticks held packed that no longer decode) ends the walk,
    /// and whoever walks fails with it (CR-R5-F01).
    fn visit(&self, f: &mut dyn FnMut(&ProcTick)) -> Result<(), ProcBlockError>;
}

impl ProcTicks for [ProcTick] {
    fn visit(&self, f: &mut dyn FnMut(&ProcTick)) -> Result<(), ProcBlockError> {
        self.iter().for_each(f);
        Ok(())
    }
}

/// Rows the encoder holds unpacked at a time (about 3.7 MB as `InstanceRows`, 112 B per row): a block with more
/// rows is encoded in several walks over its ticks, one per batch of instances.
pub const ENCODE_BATCH_ROWS: usize = 1 << 15;

/// Encodes the process data of one block (the ticks of one group that hold process data).
pub fn encode_proc_block(ticks: &[ProcTick]) -> Result<Vec<u8>, ProcBlockError> {
    encode_proc_block_from(ticks)
}

/// [`encode_proc_block`] over ticks walked through [`ProcTicks`]; the bytes are the same.
pub fn encode_proc_block_from(
    ticks: &(impl ProcTicks + ?Sized),
) -> Result<Vec<u8>, ProcBlockError> {
    encode_in_batches(ticks, ENCODE_BATCH_ROWS)
}

fn encode_in_batches(
    ticks: &(impl ProcTicks + ?Sized),
    batch_rows: usize,
) -> Result<Vec<u8>, ProcBlockError> {
    // First walk: the checks of `valid_ticks` (an order error wins over a tick error, as there), the tick
    // columns and the row count of each instance.
    let mut order_error = false;
    let mut tick_error: Option<&'static str> = None;
    let mut previous: Option<Timestamp> = None;
    let mut micros: Vec<i64> = Vec::new();
    let mut others: [Vec<i64>; 4] = [const { Vec::new() }; 4];
    let mut foreground: Vec<i64> = Vec::new();
    let mut counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
    let mut rows = 0usize;
    ticks.visit(&mut |t| {
        order_error |= previous.is_some_and(|p| p >= t.tick);
        previous = Some(t.tick);
        if tick_error.is_none()
            && let Err(e) = valid_tick(t)
        {
            tick_error = Some(e);
        }
        micros.push(t.tick.micros());
        let o = t.other;
        for (column, v) in
            others
                .iter_mut()
                .zip([o.processes, o.cpu_time, o.private_bytes, o.io_bytes])
        {
            column.push(v);
        }
        foreground.push(t.foreground.unwrap_or(0));
        rows += t.rows.len();
        for r in &t.rows {
            *counts.entry(r.instance).or_default() += 1;
        }
    })?;
    if order_error {
        return Err(ProcBlockError::Invalid(
            "process ticks not strictly increasing",
        ));
    }
    if let Some(e) = tick_error {
        return Err(ProcBlockError::Invalid(e));
    }
    if micros.len() > MAX_BLOCK_TICKS || rows > MAX_BLOCK_ROWS {
        return Err(ProcBlockError::Invalid(
            "too many ticks or rows in one block",
        ));
    }
    let mut w = Writer::new();
    w.varint(micros.len() as u64);
    pcol::put(&mut w, &micros);
    for column in &others {
        pcol::put(&mut w, column);
    }
    pcol::put(&mut w, &foreground);
    drop((micros, others, foreground));
    w.varint(counts.len() as u64);
    let ids: Vec<i64> = counts.keys().copied().collect();
    pcol::put(&mut w, &ids);
    // Then one walk per batch of instances (in id order), holding only that batch's rows.
    let mut render = false;
    let mut first = 0;
    while first < ids.len() {
        let mut last = first;
        let mut batch = counts[&ids[first]];
        while last + 1 < ids.len() && batch + counts[&ids[last + 1]] <= batch_rows {
            last += 1;
            batch += counts[&ids[last]];
        }
        let (lo, hi) = (ids[first], ids[last]);
        let mut instances: std::collections::BTreeMap<i64, InstanceRows> =
            std::collections::BTreeMap::new();
        let mut index = 0i64;
        ticks.visit(&mut |t| {
            for r in t.rows.iter().filter(|r| (lo..=hi).contains(&r.instance)) {
                render |= r.in_run && r.run_render;
                let e = instances.entry(r.instance).or_default();
                e.ticks.push(index);
                e.cpu.push(r.cpu_time);
                e.working_set.push(r.working_set);
                e.private.push(r.private_bytes);
                e.read.push(r.io_read);
                e.write.push(r.io_write);
                e.gpu.push(r.gpu);
                // 0 no run, 1 a BUILD run, 2 a RENDER run (version 4, DEC-172).
                e.in_run.push(match (r.in_run, r.run_render) {
                    (false, _) => 0,
                    (true, false) => 1,
                    (true, true) => 2,
                });
            }
            index += 1;
        })?;
        put_segment(&mut w, &instances);
        first = last + 1;
    }
    // The oldest version that holds the rows: version 3 unless a row is in a RENDER run (DEC-172), so blocks without
    // one keep the bytes of version 3.
    Ok(envelope::seal(
        BlobKind::Processes,
        if render {
            BLOCK_RENDER_VERSION
        } else {
            BLOCK_VERSION
        },
        0,
        &w.into_vec(),
    ))
}

/// One segment of a version 3 blob: the instance count, the row counts, then each field as one column over
/// the rows of every instance of the segment (in id order).
fn put_segment(w: &mut Writer, instances: &std::collections::BTreeMap<i64, InstanceRows>) {
    let segment: Vec<&InstanceRows> = instances.values().collect();
    w.varint(segment.len() as u64);
    let counts: Vec<i64> = segment.iter().map(|e| e.ticks.len() as i64).collect();
    pcol::put(w, &counts);
    let mut gaps = Vec::new();
    for e in &segment {
        let mut previous = -1i64;
        for &t in &e.ticks {
            gaps.push(t - previous);
            previous = t;
        }
    }
    pcol::put(w, &gaps);
    let optional = |f: fn(&InstanceRows) -> &[Option<i64>]| -> Vec<Option<i64>> {
        segment.iter().flat_map(|e| f(e).iter().copied()).collect()
    };
    let plain = |f: fn(&InstanceRows) -> &[i64]| -> Vec<i64> {
        segment.iter().flat_map(|e| f(e).iter().copied()).collect()
    };
    put_optional_v3(w, &optional(|e| &e.cpu));
    pcol::put(w, &plain(|e| &e.working_set));
    pcol::put(w, &plain(|e| &e.private));
    put_optional_v3(w, &optional(|e| &e.read));
    put_optional_v3(w, &optional(|e| &e.write));
    let gpu: Vec<Option<[i64; 3]>> = segment.iter().flat_map(|e| e.gpu.iter().copied()).collect();
    let valid: Vec<bool> = gpu.iter().map(Option::is_some).collect();
    encode_validity(&valid, w);
    for class in 0..3 {
        let present: Vec<i64> = gpu.iter().flatten().map(|g| g[class]).collect();
        pcol::put(w, &present);
    }
    pcol::put(w, &plain(|e| &e.in_run));
}

fn put_optional_v3(w: &mut Writer, values: &[Option<i64>]) {
    let valid: Vec<bool> = values.iter().map(Option::is_some).collect();
    encode_validity(&valid, w);
    let present: Vec<i64> = values.iter().flatten().copied().collect();
    pcol::put(w, &present);
}

fn get_v3(r: &mut Reader, n: usize) -> Result<Vec<i64>, ProcBlockError> {
    Ok(pcol::get(r, n)?)
}

fn get_optional_v3(r: &mut Reader, n: usize) -> Result<Vec<Option<i64>>, ProcBlockError> {
    let valid = decode_validity(n, r)?;
    let present = get_v3(r, valid.iter().filter(|v| **v).count())?;
    let mut present = present.into_iter();
    Ok(valid
        .into_iter()
        .map(|v| if v { present.next() } else { None })
        .collect())
}

/// Adds `row` to the tick at `index`, within the tick's row cap.
fn push_row(ticks: &mut [ProcTick], index: i64, row: ProcRow) -> Result<(), ProcBlockError> {
    let tick = usize::try_from(index)
        .ok()
        .and_then(|i| ticks.get_mut(i))
        .ok_or(ProcBlockError::Invalid("tick index out of range"))?;
    if tick.rows.len() >= MAX_ROWS {
        return Err(ProcBlockError::Invalid("too many process rows in one tick"));
    }
    tick.rows.push(row);
    Ok(())
}

/// The instances of a version 3 or 4 blob, segment by segment, into `ticks`; `render`: version 4, whose `perfy run`
/// column may hold 2 (a RENDER run).
fn decode_segments(
    r: &mut Reader,
    ids: &[i64],
    ticks: &mut [ProcTick],
    render: bool,
) -> Result<(), ProcBlockError> {
    let n = ticks.len();
    let mut budget = MAX_BLOCK_ROWS;
    let mut done = 0usize;
    while done < ids.len() {
        let k = r.count("instances of a segment", (ids.len() - done) as u64)?;
        if k == 0 {
            return Err(ProcBlockError::Invalid("a segment without instances"));
        }
        let counts = get_v3(r, k)?;
        let mut rows = 0usize;
        let mut sizes = Vec::with_capacity(k);
        for &c in &counts {
            let c = usize::try_from(c)
                .ok()
                .filter(|c| (1..=n).contains(c))
                .ok_or(ProcBlockError::Invalid("rows of an instance"))?;
            sizes.push(c);
            rows = rows
                .checked_add(c)
                .ok_or(ProcBlockError::Invalid("too many rows in one block"))?;
        }
        // T4-F06: the GPU validity column refuses a segment above this cap; refuse it before the row columns
        // are decoded (and allocated), not after.
        if rows > MAX_SEGMENT_ROWS {
            return Err(ProcBlockError::Invalid("too many rows in one segment"));
        }
        budget = budget
            .checked_sub(rows)
            .ok_or(ProcBlockError::Invalid("too many rows in one block"))?;
        let gaps = get_v3(r, rows)?;
        let cpu = get_optional_v3(r, rows)?;
        let working_set = get_v3(r, rows)?;
        let private = get_v3(r, rows)?;
        let read = get_optional_v3(r, rows)?;
        let write = get_optional_v3(r, rows)?;
        let gpu_valid = decode_validity(rows, r)?;
        let present = gpu_valid.iter().filter(|v| **v).count();
        let classes = [
            get_v3(r, present)?,
            get_v3(r, present)?,
            get_v3(r, present)?,
        ];
        let in_run = get_v3(r, rows)?;
        let highest = if render { 2 } else { 1 };
        if in_run.iter().any(|v| !(0..=highest).contains(v)) {
            return Err(ProcBlockError::Invalid("a perfy run flag out of its range"));
        }
        // Every row column holds `rows` values (checked by the column decoders) and the GPU columns `present`.
        let mut gpu_rows = gpu_valid.iter().scan(0usize, |next, &v| {
            Some(v.then(|| {
                let k = *next;
                *next += 1;
                [0, 1, 2].map(|c| classes[c].get(k).copied().unwrap_or(0))
            }))
        });
        let mut at = 0usize;
        for (&id, &count) in ids.iter().skip(done).zip(&sizes) {
            let mut index = -1i64;
            for _ in 0..count {
                let gap = gaps.get(at).copied().unwrap_or(0);
                if gap < 1 {
                    return Err(ProcBlockError::Invalid("tick indexes not increasing"));
                }
                index = index
                    .checked_add(gap)
                    .ok_or(ProcBlockError::Invalid("tick index out of range"))?;
                let row = ProcRow {
                    instance: id,
                    cpu_time: cpu.get(at).copied().flatten(),
                    working_set: working_set.get(at).copied().unwrap_or(0),
                    private_bytes: private.get(at).copied().unwrap_or(0),
                    io_read: read.get(at).copied().flatten(),
                    io_write: write.get(at).copied().flatten(),
                    gpu: gpu_rows.next().flatten(),
                    in_run: in_run.get(at).is_some_and(|v| *v >= 1),
                    run_render: in_run.get(at).copied() == Some(2),
                };
                push_row(ticks, index, row)?;
                at += 1;
            }
        }
        done += k;
    }
    Ok(())
}

/// Verifies and decodes a process blob.
pub fn decode_proc_block(blob: &[u8]) -> Result<Vec<ProcTick>, ProcBlockError> {
    let opened = envelope::open(blob, BlobKind::Processes, &BLOCK_VERSIONS)?;
    let v1 = opened.version >= 1;
    let v2 = opened.version >= 2;
    let v3 = opened.version >= 3;
    let column = |r: &mut Reader, n: usize| {
        if v3 { get_v3(r, n) } else { get_column(r, n) }
    };
    if opened.codec != 0 {
        return Err(ProcBlockError::Invalid("process blobs use codec 0"));
    }
    let mut r = Reader::new(opened.payload);
    let n = r.count("process block ticks", MAX_BLOCK_TICKS as u64)?;
    let micros = column(&mut r, n)?;
    let mut others = [const { Vec::new() }; 4];
    for values in &mut others {
        *values = column(&mut r, n)?;
    }
    let foreground = if v1 { column(&mut r, n)? } else { vec![0; n] };
    let mut ticks: Vec<ProcTick> = (0..n)
        .map(|i| ProcTick {
            tick: Timestamp::from_micros(micros[i]),
            other: ProcOther {
                processes: others[0][i],
                cpu_time: others[1][i],
                private_bytes: others[2][i],
                io_bytes: others[3][i],
            },
            rows: Vec::new(),
            foreground: Some(foreground[i]).filter(|f| *f != 0),
        })
        .collect();
    let instance_count = r.count("process block instances", MAX_BLOCK_TICKS as u64)?;
    let ids = column(&mut r, instance_count)?;
    if v3 {
        decode_segments(
            &mut r,
            &ids,
            &mut ticks,
            opened.version >= BLOCK_RENDER_VERSION,
        )?;
        r.finish()?;
        valid_ticks(&ticks).map_err(ProcBlockError::Invalid)?;
        return Ok(ticks);
    }
    let mut budget = MAX_BLOCK_ROWS;
    for id in ids {
        let rows = r.count("rows of an instance", n as u64)?;
        if rows == 0 {
            return Err(ProcBlockError::Invalid("an instance without rows"));
        }
        budget = budget
            .checked_sub(rows)
            .ok_or(ProcBlockError::Invalid("too many rows in one block"))?;
        let index = get_column(&mut r, rows)?;
        let cpu = get_optional(&mut r, rows)?;
        let working_set = get_column(&mut r, rows)?;
        let private = get_column(&mut r, rows)?;
        let read = get_optional(&mut r, rows)?;
        let write = get_optional(&mut r, rows)?;
        let gpu: Vec<Option<[i64; 3]>> = if v1 {
            let valid = decode_validity(rows, &mut r)?;
            let present = valid.iter().filter(|v| **v).count();
            let classes = [
                get_column(&mut r, present)?,
                get_column(&mut r, present)?,
                get_column(&mut r, present)?,
            ];
            let mut k = 0;
            valid
                .into_iter()
                .map(|v| {
                    v.then(|| {
                        let g = [classes[0][k], classes[1][k], classes[2][k]];
                        k += 1;
                        g
                    })
                })
                .collect()
        } else {
            vec![None; rows]
        };
        let in_run = if v2 {
            get_column(&mut r, rows)?
        } else {
            vec![0; rows]
        };
        if in_run.iter().any(|v| !(0..=1).contains(v)) {
            return Err(ProcBlockError::Invalid(
                "a perfy run flag other than 0 or 1",
            ));
        }
        if index.windows(2).any(|w| w[0] >= w[1]) {
            return Err(ProcBlockError::Invalid("tick indexes not increasing"));
        }
        for k in 0..rows {
            push_row(
                &mut ticks,
                index[k],
                ProcRow {
                    instance: id,
                    cpu_time: cpu[k],
                    working_set: working_set[k],
                    private_bytes: private[k],
                    io_read: read[k],
                    io_write: write[k],
                    gpu: gpu[k],
                    in_run: in_run[k] == 1,
                    run_render: false,
                },
            )?;
        }
    }
    r.finish()?;
    valid_ticks(&ticks).map_err(ProcBlockError::Invalid)?;
    Ok(ticks)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use perfy_testkit::{Rng, check};
    use std::path::Path;
    use std::sync::Arc;

    /// V5: encoding in several walks (one per batch of instances, one segment each in version 3) decodes to
    /// the ticks of a single walk.
    #[test]
    fn batched_encoding_decodes_to_the_same_ticks() {
        check("proc-block-batches", 32, |rng, _case| {
            let n = rng.below(300) as usize;
            let ticks = random_ticks(rng, n);
            let batch = 1 + rng.below(200) as usize;
            let batched = encode_in_batches(ticks.as_slice(), batch).map_err(|e| e.to_string())?;
            if decode_proc_block(&batched).map_err(|e| e.to_string())? != ticks {
                return Err(format!("{n} ticks in batches of {batch} rows differ"));
            }
            Ok(())
        });
    }

    /// Random ticks: a few instances that come and go, values with RESETs.
    pub(crate) fn random_ticks(rng: &mut Rng, n: usize) -> Vec<ProcTick> {
        let mut t = rng.range_i64(0, 4_000_000_000_000_000);
        let mut out = Vec::with_capacity(n);
        let population = 1 + rng.below(60) as i64;
        for _ in 0..n {
            t += if rng.chance(0.2) {
                10_000_000
            } else {
                1_000_000
            };
            let mut ids: Vec<i64> = (0..rng.below(MAX_ROWS as u64 + 1))
                .map(|_| 1 + rng.below(population as u64) as i64)
                .collect();
            ids.sort_unstable();
            ids.dedup();
            let foreground = (!ids.is_empty() && rng.chance(0.5))
                .then(|| ids[rng.below(ids.len() as u64) as usize]);
            let mut rows: Vec<ProcRow> = ids
                .into_iter()
                .map(|instance| ProcRow {
                    instance,
                    cpu_time: (!rng.chance(0.05)).then(|| rng.range_i64(0, 320_000_000)),
                    working_set: rng.range_i64(0, 1 << 16),
                    private_bytes: rng.range_i64(0, 1 << 16),
                    io_read: (!rng.chance(0.05)).then(|| rng.range_i64(0, 1 << 20)),
                    io_write: (!rng.chance(0.05)).then(|| rng.range_i64(0, 1 << 20)),
                    gpu: rng.chance(0.7).then(|| {
                        [
                            rng.range_i64(0, GPU_LSB_PER_UNIT),
                            if rng.chance(0.8) {
                                0
                            } else {
                                rng.range_i64(0, 50)
                            },
                            rng.range_i64(0, 20),
                        ]
                    }),
                    in_run: rng.chance(0.1),
                    run_render: false,
                })
                .collect();
            // DEC-172: some runs are RENDER runs.
            for r in &mut rows {
                r.run_render = r.in_run && rng.chance(0.3);
            }
            out.push(ProcTick {
                tick: Timestamp::from_micros(t),
                other: ProcOther {
                    processes: rng.range_i64(0, 500),
                    cpu_time: rng.range_i64(0, 1 << 30),
                    private_bytes: rng.range_i64(0, 1 << 20),
                    io_bytes: rng.range_i64(0, 1 << 30),
                },
                rows,
                foreground,
            });
        }
        out
    }

    #[test]
    fn process_blobs_round_trip() {
        check("proc-block-round-trip", 2_000, |rng, _| {
            let n = rng.below(200) as usize;
            let ticks = random_ticks(rng, n);
            let blob = encode_proc_block(&ticks).map_err(|e| e.to_string())?;
            let back = decode_proc_block(&blob).map_err(|e| e.to_string())?;
            if back == ticks {
                Ok(())
            } else {
                Err("ticks differ after a round trip".into())
            }
        });
    }

    #[test]
    fn stage_sections_round_trip() {
        check("proc-stage-round-trip", 2_000, |rng, _| {
            let n = rng.below(40) as usize;
            let ticks = random_ticks(rng, n);
            let mut w = Writer::new();
            encode_stage_ticks(&ticks, &mut w);
            let bytes = w.into_vec();
            let mut r = Reader::new(&bytes);
            let mut budget = MAX_STAGE_ROWS;
            let back =
                decode_stage_ticks(&mut r, 1 << 16, &mut budget, crate::stage::RENDER_VERSION)
                    .map_err(|e| e.to_string())?;
            r.finish().map_err(|e| e.to_string())?;
            if back == ticks {
                Ok(())
            } else {
                Err("ticks differ after a round trip".into())
            }
        });
    }

    fn fixed() -> Vec<ProcTick> {
        let row = |instance, cpu, ws, private, io| ProcRow {
            instance,
            cpu_time: cpu,
            working_set: ws,
            private_bytes: private,
            io_read: io,
            io_write: io.map(|v| v * 2),
            gpu: None,
            in_run: false,
            run_render: false,
        };
        vec![
            ProcTick {
                tick: Timestamp::from_micros(1_000_000),
                other: ProcOther {
                    processes: 300,
                    cpu_time: 1_500_000,
                    private_bytes: 4_000,
                    io_bytes: 12,
                },
                rows: vec![
                    row(1, None, 100, 80, None),
                    row(2, Some(5_000_000), 2_000, 1_900, Some(64)),
                ],
                foreground: None,
            },
            ProcTick {
                tick: Timestamp::from_micros(2_000_000),
                other: ProcOther {
                    processes: 301,
                    cpu_time: 1_400_000,
                    private_bytes: 4_001,
                    io_bytes: 0,
                },
                rows: vec![
                    row(1, Some(156_250), 100, 80, Some(0)),
                    row(2, Some(4_843_750), 2_001, 1_900, Some(128)),
                    row(7, None, 3, 1, None),
                ],
                foreground: None,
            },
        ]
    }

    /// [`fixed`] with GPU use on some rows and a foreground on the second tick (format version 1).
    fn fixed_v1() -> Vec<ProcTick> {
        let mut ticks = fixed();
        ticks[0].rows[1].gpu = Some([625, 0, 50]);
        ticks[1].rows[0].gpu = Some([0, 0, 0]);
        ticks[1].rows[1].gpu = Some([980, 3, 0]);
        ticks[1].foreground = Some(2);
        ticks
    }

    /// The bytes of a hex dump written by `perfy_testkit::golden::hex_dump`.
    fn from_hex_dump(path: &Path) -> Vec<u8> {
        std::fs::read_to_string(path)
            .expect("golden file")
            .lines()
            .flat_map(|line| line.split_whitespace().skip(1))
            .map(|b| u8::from_str_radix(b, 16).expect("hex byte"))
            .collect()
    }

    /// [`fixed_v1`] with one instance in a `perfy run` tree on one of its two rows.
    fn fixed_v2() -> Vec<ProcTick> {
        let mut ticks = fixed_v1();
        ticks[1].rows[1].in_run = true;
        ticks
    }

    /// One small fixed block; the layout must never change for format version 3.
    #[test]
    fn layout_is_stable() {
        let blob = encode_proc_block(&fixed_v2()).expect("encode");
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/proc-block-v3.hex");
        perfy_testkit::golden::assert_bytes(&golden, &blob);
        assert_eq!(decode_proc_block(&blob).expect("decode"), fixed_v2());
    }

    /// Version 2 blocks (sealed before PROC-CODEC) still decode, the small block and the one of several
    /// batches (CR-R5-F03: that golden file was written by `encode_proc_block` at commit af05a04).
    #[test]
    fn version_2_blocks_still_decode() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
        assert_eq!(
            decode_proc_block(&from_hex_dump(&dir.join("proc-block-v2.hex"))).expect("decode"),
            fixed_v2()
        );
        assert_eq!(
            decode_proc_block(&from_hex_dump(&dir.join("proc-block-v2-batches.hex")))
                .expect("decode"),
            fixed_batches()
        );
    }

    /// A block of several segments (batches of 40 and 100 rows) has a fixed layout too, and every batch size
    /// decodes to the same ticks.
    #[test]
    fn a_block_in_several_segments_is_stable() {
        let ticks = fixed_batches();
        let golden =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/proc-block-v3-segments.hex");
        let blob = encode_in_batches(ticks.as_slice(), 40).expect("encode");
        perfy_testkit::golden::assert_bytes(&golden, &blob);
        for batch_rows in [40, 100, ENCODE_BATCH_ROWS] {
            let blob = encode_in_batches(ticks.as_slice(), batch_rows).expect("encode");
            assert_eq!(
                decode_proc_block(&blob).expect("decode"),
                ticks,
                "{batch_rows}"
            );
        }
    }

    /// PROC-CODEC: version 3 needs fewer bytes than version 2 for the same block (on the M2c capture's blocks
    /// of many short-lived processes the gain is about a third, storage-format.md section 5.5).
    #[test]
    fn version_3_needs_fewer_bytes_than_version_2_for_the_same_block() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
        let v2 = from_hex_dump(&dir.join("proc-block-v2-batches.hex"));
        let v3 = encode_proc_block(&fixed_batches()).expect("encode");
        assert!(
            v3.len() < v2.len(),
            "{} against {} bytes",
            v3.len(),
            v2.len()
        );
    }

    /// 30 ticks of 12 instances that come and go (instance `k` is present at tick `i` when `(i + k) % 4 != 0`,
    /// so 9 rows a tick and about 22 rows per instance), each optional value absent somewhere, GPU use on
    /// even instances, a foreground, rows in a run and a gap of 10 s.
    fn fixed_batches() -> Vec<ProcTick> {
        (0..30i64)
            .map(|i| {
                let rows: Vec<ProcRow> = (1..=12i64)
                    .filter(|k| (i + k) % 4 != 0)
                    .map(|k| ProcRow {
                        instance: k * 7,
                        cpu_time: ((i * k) % 5 != 0).then_some(i * 10_000 + k * 333),
                        working_set: 100 + k * 50 + i % 3,
                        private_bytes: 80 + k * 40 + (i * k) % 7,
                        io_read: ((i + k) % 6 != 0).then_some((i * k) % 9 * 64),
                        io_write: ((i + 2 * k) % 5 != 0).then_some(k * 3),
                        gpu: (k % 2 == 0).then_some([(i * k) % 1_000, 0, k % 3 * 10]),
                        in_run: k % 5 == 0,
                        run_render: false,
                    })
                    .collect();
                let foreground = rows.get((i % 3) as usize).map(|r| r.instance);
                ProcTick {
                    tick: Timestamp::from_micros(
                        1_700_000_000_000_000 + i * 1_000_000 + if i > 20 { 9_000_000 } else { 0 },
                    ),
                    other: ProcOther {
                        processes: 150 + i % 4,
                        cpu_time: i * 1_000,
                        private_bytes: 2_048 + i,
                        io_bytes: i * 17,
                    },
                    rows,
                    foreground,
                }
            })
            .collect()
    }

    /// Version 1 blocks (sealed before DEC-99 item 4) still decode, with no process in a run.
    #[test]
    fn version_1_blocks_still_decode() {
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/proc-block-v1.hex");
        assert_eq!(
            decode_proc_block(&from_hex_dump(&golden)).expect("decode"),
            fixed_v1()
        );
    }

    /// Version 0 blocks (sealed before M8.13) still decode, without foreground and GPU values.
    #[test]
    fn version_0_blocks_still_decode() {
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/proc-block-v0.hex");
        assert_eq!(
            decode_proc_block(&from_hex_dump(&golden)).expect("decode"),
            fixed()
        );
    }

    #[test]
    fn rule_violations_are_refused() {
        let mut backward = fixed();
        backward.swap(0, 1);
        assert_eq!(
            encode_proc_block(&backward),
            Err(ProcBlockError::Invalid(
                "process ticks not strictly increasing"
            )),
            "tick order"
        );
        let mut repeated = fixed();
        repeated[1].rows[1].instance = 1;
        assert_eq!(
            encode_proc_block(&repeated),
            Err(ProcBlockError::Invalid(
                "process rows not in strictly increasing instance order"
            )),
            "instance order"
        );
        let mut negative = fixed();
        negative[0].rows[0].working_set = -1;
        assert_eq!(
            encode_proc_block(&negative),
            Err(ProcBlockError::Invalid(
                "negative value or instance id in a process row"
            )),
            "negative value"
        );
        let mut many = fixed();
        many[0].rows = (1..=MAX_ROWS as i64 + 1)
            .map(|instance| ProcRow {
                instance,
                ..many[0].rows[0]
            })
            .collect();
        assert_eq!(
            encode_proc_block(&many),
            Err(ProcBlockError::Invalid("too many process rows in one tick")),
            "rows per tick"
        );
        let mut busy = fixed_v1();
        busy[0].rows[1].gpu = Some([GPU_LSB_PER_UNIT + 1, 0, 0]);
        assert_eq!(
            encode_proc_block(&busy),
            Err(ProcBlockError::Invalid(
                "GPU engine use outside 0 to 100 % in a process row"
            )),
            "GPU use above 100 %"
        );
        let mut stray = fixed_v1();
        stray[0].foreground = Some(7);
        assert_eq!(
            encode_proc_block(&stray),
            Err(ProcBlockError::Invalid(
                "the foreground is not one of the tick's rows"
            )),
            "a foreground without its row"
        );
        // Trailing bytes and a wrong codec byte.
        let blob = encode_proc_block(&fixed()).expect("encode");
        let opened = envelope::open(&blob, BlobKind::Processes, &[BLOCK_VERSION]).expect("open");
        let mut longer = opened.payload.to_vec();
        longer.push(0);
        assert!(
            decode_proc_block(&envelope::seal(
                BlobKind::Processes,
                BLOCK_VERSION,
                0,
                &longer
            ))
            .is_err()
        );
        assert!(
            decode_proc_block(&envelope::seal(
                BlobKind::Processes,
                BLOCK_VERSION,
                1,
                opened.payload
            ))
            .is_err()
        );
    }

    /// DEC-172: a row in a RENDER run round-trips in a version 4 block; a block without one keeps version 3 and its
    /// bytes; a version 3 block whose run column holds 2 is refused.
    #[test]
    fn a_render_run_row_needs_version_4_and_only_it_writes_it() {
        let plain = encode_proc_block(&fixed()).expect("encode");
        let version = |b: &[u8]| {
            envelope::open(b, BlobKind::Processes, &BLOCK_VERSIONS)
                .map(|o| o.version)
                .ok()
        };
        assert_eq!(version(&plain), Some(BLOCK_VERSION));
        let mut render = fixed();
        render[1].rows[0].in_run = true;
        render[1].rows[0].run_render = true;
        render[1].rows[1].in_run = true;
        let blob = encode_proc_block(&render).expect("encode");
        assert_eq!(version(&blob), Some(BLOCK_RENDER_VERSION));
        assert_eq!(decode_proc_block(&blob).expect("decode"), render);
        let opened = envelope::open(&blob, BlobKind::Processes, &BLOCK_VERSIONS).expect("open");
        let as_v3 = envelope::seal(BlobKind::Processes, BLOCK_VERSION, 0, opened.payload);
        assert_eq!(
            decode_proc_block(&as_v3),
            Err(ProcBlockError::Invalid("a perfy run flag out of its range")),
            "a RENDER run in a version 3 block"
        );
    }
    #[test]
    fn arbitrary_payloads_never_panic() {
        check("proc-block-arbitrary-payload", 100_000, |rng, _| {
            let len = rng.below(64) as usize;
            let mut payload = rng.bytes(len);
            for b in payload.iter_mut().take(6) {
                if rng.chance(0.7) {
                    *b %= 4;
                }
            }
            for version in BLOCK_VERSIONS {
                let _ =
                    decode_proc_block(&envelope::seal(BlobKind::Processes, version, 0, &payload));
            }
            Ok(())
        });
    }

    /// A process blob of one tick with one row of instance `id` (built by hand: the encoder refuses a bad id).
    fn block_with_instance(id: i64) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(1);
        put_column(&mut w, &[1_000_000]);
        for _ in 0..5 {
            // The four "other" columns and the foreground column.
            put_column(&mut w, &[0]);
        }
        w.varint(1);
        put_column(&mut w, &[id]);
        w.varint(1);
        put_column(&mut w, &[0]);
        put_optional(&mut w, &[None]);
        put_column(&mut w, &[0]);
        put_column(&mut w, &[0]);
        put_optional(&mut w, &[None]);
        put_optional(&mut w, &[None]);
        encode_validity(&[false], &mut w);
        for _ in 0..3 {
            put_column(&mut w, &[]);
        }
        // Version 2: the in_run column.
        put_column(&mut w, &[0]);
        envelope::seal(BlobKind::Processes, 2, 0, &w.into_vec())
    }

    /// SG4-F01 (BC-66): a decoded instance id of `i64::MIN` is refused, never a panic; 0 and negative ids too.
    #[test]
    fn an_instance_id_of_i64_min_is_refused_without_a_panic() {
        assert_eq!(
            decode_proc_block(&block_with_instance(1)).map(|t| t.len()),
            Ok(1)
        );
        for id in [i64::MIN, -1, 0] {
            assert!(
                matches!(
                    decode_proc_block(&block_with_instance(id)),
                    Err(ProcBlockError::Invalid(_))
                ),
                "{id}"
            );
        }
        let mut w = Writer::new();
        let tick = |instance| ProcTick {
            tick: Timestamp::from_micros(1_000_000),
            other: ProcOther::default(),
            rows: vec![ProcRow {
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
        };
        // The stage section: the first row's instance delta is u64::MAX in zigzag form, i64::MIN.
        encode_stage_ticks(&[tick(i64::MIN)], &mut w);
        let section = w.into_vec();
        let mut r = Reader::new(&section);
        let mut budget = MAX_STAGE_ROWS;
        let ticks = decode_stage_ticks(&mut r, 1, &mut budget, STAGE_GPU_VERSION).expect("decodes");
        assert_eq!(ticks[0].rows[0].instance, i64::MIN);
        assert!(valid_ticks(&ticks).is_err());
        assert_eq!(
            encode_proc_block(&[tick(i64::MIN)]),
            Err(ProcBlockError::Invalid(
                "negative value or instance id in a process row"
            )),
            "the encoder refuses it too"
        );
    }

    /// Varints the mutation campaigns splice into valid payloads (SG4-F14): the zigzag forms of `i64::MIN`
    /// (`u64::MAX`), `i64::MAX` and -1, values beyond every count, and the largest one-byte value.
    const EXTREME_VARINTS: [u64; 7] = [
        u64::MAX,
        u64::MAX - 1,
        1,
        1 << 63,
        (1 << 32) + 1,
        1 << 21,
        0x7f,
    ];

    /// The end of the varint that starts at `at` (its last byte has the high bit clear).
    fn varint_end(p: &[u8], at: usize) -> usize {
        let mut end = at;
        while let Some(b) = p.get(end) {
            end += 1;
            if b & 0x80 == 0 {
                break;
            }
        }
        end
    }

    /// One to four mutations of a valid payload: a flipped bit, a byte set to an edge value, an extreme varint
    /// inserted or written over the varint at a random position, or a truncation; one case in twenty stays
    /// unchanged (it must decode).
    pub(crate) fn mutate(rng: &mut Rng, payload: &[u8]) -> Vec<u8> {
        let mut p = payload.to_vec();
        if rng.chance(0.05) {
            return p;
        }
        for _ in 0..1 + rng.below(4) {
            let at = rng.below(p.len() as u64 + 1) as usize;
            match rng.below(6) {
                0 => {
                    if let Some(b) = p.get_mut(at) {
                        *b ^= 1 << rng.below(8);
                    }
                }
                1 => {
                    if let Some(b) = p.get_mut(at) {
                        *b = [0, 1, 0x7f, 0x80, 0xff][rng.below(5) as usize];
                    }
                }
                mode @ (2..=4) => {
                    let mut w = Writer::new();
                    w.varint(EXTREME_VARINTS[rng.below(EXTREME_VARINTS.len() as u64) as usize]);
                    let end = if mode == 2 { at } else { varint_end(&p, at) };
                    p.splice(at..end, w.into_vec());
                }
                _ => p.truncate(at),
            }
        }
        p
    }

    /// Valid payloads to mutate: current-version process blobs from random ticks, half of them encoded in
    /// small batches (T4-F03), so that the pool holds blobs of several segments and the decoder's loop over
    /// segments is reached by mutations of every kind, not only by one that happens to rewrite a count.
    fn block_pool() -> Vec<Vec<u8>> {
        let mut rng = Rng::new(0x5634_f14b);
        let mut multi = 0;
        let pool: Vec<Vec<u8>> = (0..128)
            .filter_map(|i| {
                let n = 1 + rng.below(12) as usize;
                let ticks = random_ticks(&mut rng, n);
                let blob = if i % 2 == 0 {
                    encode_proc_block(&ticks).ok()?
                } else {
                    let small =
                        encode_in_batches(ticks.as_slice(), 1 + rng.below(24) as usize).ok()?;
                    if encode_proc_block(&ticks).ok()? != small {
                        multi += 1;
                    }
                    small
                };
                let opened = envelope::open(&blob, BlobKind::Processes, &BLOCK_VERSIONS).ok()?;
                Some(opened.payload.to_vec())
            })
            .collect();
        assert!(multi >= 32, "{multi} blobs of several segments in the pool");
        pool
    }

    /// Mutates valid process blobs `cases` times; returns the decoded and refused counts. A panic fails the
    /// case with its replay seed.
    fn block_campaign(name: &str, cases: u64) -> (u64, u64) {
        let pool = block_pool();
        let (mut decoded, mut refused) = (0u64, 0u64);
        check(name, cases, |rng, _| {
            let payload = &pool[rng.below(pool.len() as u64) as usize];
            // Every accepted version reads the mutated payloads (older ones have fewer columns).
            let version = BLOCK_VERSIONS[rng.below(BLOCK_VERSIONS.len() as u64) as usize];
            let blob = envelope::seal(BlobKind::Processes, version, 0, &mutate(rng, payload));
            match std::panic::catch_unwind(|| decode_proc_block(&blob)) {
                Ok(Ok(_)) => decoded += 1,
                Ok(Err(_)) => refused += 1,
                Err(_) => return Err("the decoder panicked".to_owned()),
            }
            Ok(())
        });
        (decoded, refused)
    }

    /// SG4-F14: mutated valid blobs (extreme varints included) never make the decoder panic; the guard keeps the
    /// campaign from holding vacuously.
    #[test]
    fn mutated_blobs_never_panic() {
        let (decoded, refused) = block_campaign("proc-block-mutation", 100_000);
        // BC-3412: one replayed case is decoded or refused once.
        if perfy_testkit::prop::whole_campaigns() {
            assert!(decoded > 1_000, "{decoded} decoded");
            assert!(refused > 10_000, "{refused} refused");
        }
    }

    /// T4-F06: a version 3 segment whose instance row counts sum above the GPU validity cap (two instances of
    /// 2^20 rows each, in a blob of a few kilobytes) is refused as soon as the counts are summed, before its row
    /// columns are decoded, with the segment's own reason.
    #[test]
    fn a_segment_above_the_validity_cap_is_refused_before_its_row_columns() {
        let n = MAX_BLOCK_TICKS;
        let mut w = Writer::new();
        w.varint(n as u64);
        let micros: Vec<i64> = (1..=n as i64).map(|i| i * 1_000_000).collect();
        pcol::put(&mut w, &micros);
        for _ in 0..5 {
            pcol::put(&mut w, &vec![0; n]);
        }
        w.varint(2);
        pcol::put(&mut w, &[1, 2]);
        w.varint(2);
        pcol::put(&mut w, &[n as i64, n as i64]);
        let payload = w.into_vec();
        assert!(payload.len() < 16_384, "{} bytes", payload.len());
        let blob = envelope::seal(BlobKind::Processes, 3, 0, &payload);
        assert!(
            matches!(
                decode_proc_block(&blob),
                Err(ProcBlockError::Invalid("too many rows in one segment"))
            ),
            "{:?}",
            decode_proc_block(&blob).map(|t| t.len())
        );
    }
    #[test]
    fn slow_mutated_blobs_never_panic_in_a_million_cases() {
        let (decoded, refused) = block_campaign("proc-block-mutation-slow", 1_000_000);
        if perfy_testkit::prop::whole_campaigns() {
            assert!(decoded > 10_000 && refused > 100_000, "{decoded} {refused}");
        }
    }

    #[test]
    fn quantization_rounds_half_up_at_the_resolution_table() {
        assert_eq!(quantize_bytes(0, MEMORY_LSB_B), 0);
        assert_eq!(quantize_bytes(MEMORY_LSB_B / 2 - 1, MEMORY_LSB_B), 0);
        assert_eq!(quantize_bytes(MEMORY_LSB_B / 2, MEMORY_LSB_B), 1);
        assert_eq!(quantize_bytes(3 * IO_LSB_B + 511, IO_LSB_B), 3);
        assert_eq!(quantize_bytes(3 * IO_LSB_B + 512, IO_LSB_B), 4);
        assert_eq!(quantize_bytes(u64::MAX, 1), i64::MAX, "saturates");
        let row = ProcessRow {
            pid: 1,
            create_time: 2,
            parent_pid: 0,
            image: Arc::from("cargo.exe"),
            cpu_time: Some(-5),
            working_set: 3 * MEMORY_LSB_B,
            private_bytes: MEMORY_LSB_B + 1,
            io_read_bytes: Some(2048),
            io_write_bytes: None,
            threads: 1,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        assert_eq!(
            quantize_row(&row, 9),
            ProcRow {
                instance: 9,
                cpu_time: None,
                working_set: 3,
                private_bytes: 1,
                io_read: Some(2),
                io_write: None,
                gpu: None,
                in_run: false,
                run_render: false,
            }
        );
    }

    #[test]
    fn gpu_use_is_quantized_at_0_1_percent() {
        assert_eq!(quantize_ratio(0.0), 0);
        assert_eq!(quantize_ratio(0.30049), 300);
        assert_eq!(quantize_ratio(0.3005), 301, "half up");
        assert_eq!(quantize_ratio(1.02), GPU_LSB_PER_UNIT, "clamped");
        assert_eq!(quantize_ratio(-0.5), 0, "clamped");
        assert_eq!(quantize_ratio(f64::NAN), 0);
        let row = ProcessRow {
            gpu: Some(GpuUse {
                util_3d: 0.625,
                util_compute: 0.0,
                util_video_codec: 0.0504,
            }),
            ..fixed_row()
        };
        assert_eq!(quantize_row(&row, 1).gpu, Some([625, 0, 50]));
        assert_eq!(quantize_row(&fixed_row(), 1).gpu, None);
    }

    fn fixed_row() -> ProcessRow {
        ProcessRow {
            pid: 1,
            create_time: 2,
            parent_pid: 0,
            image: Arc::from("game.exe"),
            cpu_time: Some(5),
            working_set: 0,
            private_bytes: 0,
            io_read_bytes: None,
            io_write_bytes: None,
            threads: 1,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        }
    }

    #[test]
    fn version_1_stage_sections_decode_without_gpu_and_foreground() {
        let ticks: Vec<ProcTick> = fixed()
            .into_iter()
            .map(|mut t| {
                t.foreground = None;
                t
            })
            .collect();
        let mut w = Writer::new();
        // The version 1 layout: no foreground varint, no GPU presence bit.
        w.varint(ticks.len() as u64);
        let mut previous: Option<i64> = None;
        for t in &ticks {
            let micros = t.tick.micros();
            w.zigzag(previous.map_or(micros, |p| micros - p));
            previous = Some(micros);
            for v in [
                t.other.processes,
                t.other.cpu_time,
                t.other.private_bytes,
                t.other.io_bytes,
            ] {
                w.zigzag(v);
            }
            w.varint(t.rows.len() as u64);
            let mut instance = 0;
            for r in &t.rows {
                w.zigzag(r.instance - instance);
                instance = r.instance;
                let bits = u8::from(r.cpu_time.is_some())
                    | (u8::from(r.io_read.is_some()) << 1)
                    | (u8::from(r.io_write.is_some()) << 2);
                w.u8(bits);
                for v in [
                    r.cpu_time,
                    Some(r.working_set),
                    Some(r.private_bytes),
                    r.io_read,
                    r.io_write,
                ]
                .into_iter()
                .flatten()
                {
                    w.zigzag(v);
                }
            }
        }
        let bytes = w.into_vec();
        let mut budget = MAX_STAGE_ROWS;
        let back = decode_stage_ticks(&mut Reader::new(&bytes), 16, &mut budget, 1).expect("v1");
        assert_eq!(back, ticks);
        // A version 2 section does not read as version 1.
        let mut w = Writer::new();
        encode_stage_ticks(&fixed_v1(), &mut w);
        let v2 = w.into_vec();
        let mut budget = MAX_STAGE_ROWS;
        let mut r = Reader::new(&v2);
        let as_v1 = decode_stage_ticks(&mut r, 16, &mut budget, 1);
        assert!(as_v1.is_err() || r.finish().is_err());
    }

    #[test]
    fn idle_ticks_are_kept_on_the_10_s_grid_only() {
        let kept = |activity| {
            (-25..25)
                .filter(|s| keeps(activity, Timestamp::from_secs(*s)))
                .collect::<Vec<i64>>()
        };
        assert_eq!(kept(Activity::Idle), [-20, -10, 0, 10, 20]);
        assert_eq!(kept(Activity::Active).len(), 50);
        assert_eq!(kept(Activity::Unknown).len(), 50);
        assert!(!keeps(Activity::Idle, Timestamp::from_micros(10_000_001)));
    }

    #[test]
    fn long_image_names_are_cut_at_a_character_boundary() {
        let name = "é".repeat(MAX_IMAGE_BYTES);
        let cut = bounded_image(&name);
        assert!(cut.len() <= MAX_IMAGE_BYTES && cut.len() >= MAX_IMAGE_BYTES - 1);
        assert_eq!(bounded_image("cargo.exe"), "cargo.exe");
    }
}
