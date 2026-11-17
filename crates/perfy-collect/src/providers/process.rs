//! Process provider (docs/design/sensors.md section 4.2): one NtQuerySystemInformation class-5 snapshot per tick,
//! read through a `perfy_win::nt::ProcessReader` that keeps its buffer, plus the class-2 counters.
//!
//! It writes system-wide series only (processes are not series, section 15): process, thread and handle counts, the
//! ready queue, context switches and system calls per second, the busiest thread's CPU fraction (`t`) and the
//! saturated threads of its process (`k`) for the classifier (docs/design/analytics.md section 3), and the working
//! set of the `Memory Compression` process as `mem.compressed` on the entity `mem` (the memory provider does not
//! write it).
//!
//! Per-process data: every tick also builds a [`ProcessTick`] (`perfy_model::process`), the union of the top
//! [`TOP_N`] processes by CPU time, private bytes, I/O bytes and GPU engine use plus an "other" bucket, with
//! instances keyed by (PID, CreateTime) so that a reused PID is a new instance (BC-04). GPU engine use (M8.12)
//! comes from the provider's own PDH `GPU Engine` query, collected right before the snapshot and joined to the
//! snapshot's instance of each PID ([`super::process_gpu`]); a process is ranked for the GPU only from
//! [`GPU_RANK_MIN`] of its busiest engine class. `sample()` hands it to the runtime with
//! `FrameWriter::put_processes`; the runtime carries it next to the frame of the same tick to the store.
//!
//! Frame target (SG4-F02): while a frame capture runs, the snapshot's view of its target PID is recorded for the
//! capture's check ([`crate::frametiming::check::record`]), so that the check needs no second snapshot per tick.
//! Likewise the thread count of the collector's own row is noted for the self-cost provider of the same tick
//! ([`super::self_cost::note_own_threads`], item 259).
//!
//! `perfy run` trees (DEC-99 item 4): each tick the provider reads the open run roots ([`crate::runs`]), marks
//! the kept rows whose process is in a run's tree over the whole snapshot (`ProcessRow::in_run`), and closes the
//! roots whose process has exited.
//!
//! Deltas need a previous snapshot of the same instance: the first sample after construction or resume, a new
//! instance and a counter that went backwards give no value, with RESET (BC-02, BC-05). The previous times of
//! the threads are kept per instance, in the snapshot's order, and found in that order (item 259, [`Finder`]):
//! no map of every thread of the system is filled each second. Intervals come from the
//! monotonic clock read right after each snapshot, never from wall-clock time. The idle process (PID 0) is left out
//! of every count and of the thread metrics: its threads' "busy" time is idle time.

use super::process_gpu::{self, ByPid, ProcessGpu};
use super::{Slots, desc, res};
use crate::frametiming::check as frame_check;
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use crate::runs;
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKind};
pub use perfy_model::process::{GPU_RANK_MIN, OtherBucket, ProcessRow, ProcessTick, TOP_N};
use perfy_model::status::ReasonCode;
use perfy_model::units::Unit;
use perfy_win::nt::{self, ProcessReader, ProcessSnapshot, SystemPerformance};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;
use std::time::Instant;

/// Source name of every series of this provider.
pub const SOURCE: &str = "nt-proc";
/// Image name of the process whose working set is the compression store (sensors.md section 4.1).
pub const COMPRESSION_IMAGE: &str = "Memory Compression";
/// A thread using at least this fraction of one logical processor is saturated (`k`, analytics.md section 5.1).
pub const SATURATED: f64 = 0.9;
/// Intervals shorter than this give no rates (a tick that ran twice in a row, or a clock problem).
const MIN_INTERVAL_S: f64 = 0.05;
/// Class-5 times are in 100 ns units.
const TIME_UNITS_PER_S: f64 = 1e7;

/// Series in `describe()` order (`S_*` are their positions): metric, on `mem` (else `sys`), unit, resolution.
const SERIES: [(&str, bool, Unit, f64); 9] = [
    ("proc.count", false, Unit::Count, res::STATE),
    ("proc.threads", false, Unit::Count, res::STATE),
    ("proc.handles", false, Unit::Count, res::STATE),
    ("cpu.queue.ready", false, Unit::Count, res::STATE),
    ("cpu.context_switches", false, Unit::PerSecond, res::RATE),
    ("cpu.system_calls", false, Unit::PerSecond, res::RATE),
    ("cpu.thread.max_busy", false, Unit::Ratio, res::RATIO),
    ("cpu.thread.saturated", false, Unit::Count, res::STATE),
    ("mem.compressed", true, Unit::Byte, res::MEMORY_B),
];
const S_COUNT: usize = 0;
const S_THREADS: usize = 1;
const S_HANDLES: usize = 2;
const S_READY: usize = 3;
const S_CONTEXT_SWITCHES: usize = 4;
const S_SYSTEM_CALLS: usize = 5;
const S_THREAD_MAX: usize = 6;
const S_THREAD_SATURATED: usize = 7;
const S_COMPRESSED: usize = 8;

/// A process instance: PID and CreateTime (100 ns since 1601). A reused PID has another CreateTime.
pub type InstanceKey = (u64, i64);

/// Hasher for the per-tick maps: keys are integers chosen by the kernel, not by an attacker who could aim for
/// collisions, and about 9,000 thread keys are hashed every second, so SipHash is not needed.
#[derive(Default)]
struct IdHasher(u64);

const HASH_K: u64 = 0x517C_C1B7_2722_0A95;

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(u64::from(*b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(HASH_K);
    }

    fn write_i64(&mut self, n: i64) {
        self.write_u64(u64::from_ne_bytes(n.to_ne_bytes()));
    }
}

type Map<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

/// Cumulative counters of one instance at the previous snapshot.
#[derive(Debug, Clone)]
struct Instance {
    image: Arc<str>,
    cpu_time: i64,
    read_bytes: u64,
    write_bytes: u64,
    /// Its threads in [`Tracker::thread_times`]: the position of the first and their count.
    threads: (usize, usize),
}

/// The cumulative user and kernel time of one thread at the previous snapshot. A thread is (TID, CreateTime): a
/// reused TID has another CreateTime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ThreadBase {
    id: u64,
    create_time: i64,
    time: i64,
}

/// Finds the baseline of each thread of one instance among its threads of the previous snapshot (item 259,
/// P-F16: every thread of the system was looked up in, and inserted into, one map of about 9 000 keys each
/// second).
///
/// A snapshot lists the threads of a process in the same order from one tick to the next, the new ones at the
/// end and the exited ones gone, so the thread asked for is almost always the next one of the previous list, or
/// a few entries further when threads in between exited: one comparison, no hashing. When it is not there (an
/// order that changed, many exits), the previous threads of this instance are put in a map once, and the search
/// goes on in it, so every thread that was in the previous snapshot is found whatever the order, at a cost that
/// stays linear in the instance's threads.
struct Finder<'a> {
    before: &'a [ThreadBase],
    /// The entry after the one found last.
    next: usize,
    /// Entries passed over: threads that exited, or that come later in this snapshot.
    passed: usize,
    /// (TID, CreateTime) to position in `before`, filled at the first search that needs it.
    index: &'a mut Map<(u64, i64), usize>,
    indexed: bool,
}

/// How far ahead of the expected entry a thread is looked for before the instance's threads are indexed.
const LOOK_AHEAD: usize = 4;

impl<'a> Finder<'a> {
    fn new(before: &'a [ThreadBase], index: &'a mut Map<(u64, i64), usize>) -> Finder<'a> {
        Finder {
            before,
            next: 0,
            passed: 0,
            index,
            indexed: false,
        }
    }

    /// The time of thread (`id`, `create_time`) at the previous snapshot, if it was in it.
    fn find(&mut self, id: u64, create_time: i64) -> Option<i64> {
        let ahead = self.before.get(self.next..).unwrap_or(&[]);
        let near = ahead
            .iter()
            .take(LOOK_AHEAD.saturating_add(1))
            .position(|b| b.id == id && b.create_time == create_time);
        if let Some(k) = near {
            let found = ahead.get(k)?;
            self.passed = self.passed.saturating_add(k);
            self.next = self.next.saturating_add(k).saturating_add(1);
            return Some(found.time);
        }
        // Nothing left that was not found already: a new thread.
        if ahead.is_empty() && self.passed == 0 {
            return None;
        }
        if !self.indexed {
            self.index.clear();
            self.index.extend(
                self.before
                    .iter()
                    .enumerate()
                    .map(|(i, b)| ((b.id, b.create_time), i)),
            );
            self.indexed = true;
        }
        let at = *self.index.get(&(id, create_time))?;
        if at >= self.next {
            self.passed = self.passed.saturating_add(at.saturating_sub(self.next));
            self.next = at.saturating_add(1);
        }
        self.before.get(at).map(|b| b.time)
    }
}

/// System-wide values of one tick; `None` where no value exists (rates without a baseline).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickValues {
    pub processes: u32,
    pub threads: u64,
    pub handles: u64,
    pub ready_threads: u32,
    pub context_switches_per_s: Option<f64>,
    pub system_calls_per_s: Option<f64>,
    pub max_thread_busy: Option<f64>,
    pub saturated_threads: Option<u32>,
    /// Working set of `Memory Compression`; 0 when the process does not exist (compression off).
    pub compressed_bytes: u64,
    /// The thread count of this process's own row (`None`: not in the snapshot), for the self-cost provider
    /// (item 259, P-F16: it then takes no thread snapshot of its own).
    pub own_threads: Option<u32>,
}

/// The delta of a cumulative counter, or `None` when it went backwards (reset; BC-05).
fn forward_i64(prev: i64, cur: i64) -> Option<i64> {
    cur.checked_sub(prev).filter(|d| *d >= 0)
}

fn forward_u64(prev: u64, cur: u64) -> Option<u64> {
    cur.checked_sub(prev)
}

/// Rate of a 32-bit counter that wraps (class 2), over `dt` seconds.
fn rate_u32(prev: u32, cur: u32, dt: f64) -> f64 {
    f64::from(cur.wrapping_sub(prev)) / dt
}

/// The GPU ranking score of a row: its busiest engine class in millionths, 0 below [`GPU_RANK_MIN`].
fn gpu_score(r: &ProcessRow) -> u64 {
    match r.gpu.map(|g| g.busiest()) {
        Some(b) if b.is_finite() && b >= GPU_RANK_MIN => (b.min(1.0) * 1e6) as u64,
        _ => 0,
    }
}

/// Indexes of the union of the top `n` rows by each resource (rows with nothing to show for a resource are not
/// ranked for it), sorted ascending. Ties go to the lower (PID, CreateTime).
pub fn select_top(rows: &[ProcessRow], n: usize) -> Vec<usize> {
    type Score = fn(&ProcessRow) -> u64;
    let scores: [Score; perfy_model::process::RESOURCES] = [
        |r| r.cpu_time.map_or(0, |t| u64::try_from(t).unwrap_or(0)),
        |r| r.private_bytes,
        ProcessRow::io_bytes,
        gpu_score,
    ];
    let mut keep = vec![false; rows.len()];
    let mut order: Vec<usize> = Vec::with_capacity(rows.len());
    for score in scores {
        order.clear();
        order.extend((0..rows.len()).filter(|&i| rows.get(i).is_some_and(|r| score(r) > 0)));
        order.sort_unstable_by(|&a, &b| match (rows.get(a), rows.get(b)) {
            (Some(ra), Some(rb)) => score(rb)
                .cmp(&score(ra))
                .then((ra.pid, ra.create_time).cmp(&(rb.pid, rb.create_time))),
            _ => std::cmp::Ordering::Equal,
        });
        for &i in order.iter().take(n) {
            if let Some(k) = keep.get_mut(i) {
                *k = true;
            }
        }
    }
    (0..rows.len())
        .filter(|&i| keep.get(i).copied().unwrap_or(false))
        .collect()
}

/// The state kept between snapshots, and the derivation of one tick (no OS calls: tests feed constructed buffers).
#[derive(Debug, Default)]
pub struct Tracker {
    instances: Map<InstanceKey, Instance>,
    /// The threads of every instance of the previous snapshot, instance after instance, each in the snapshot's
    /// order ([`Instance::threads`] is an instance's part).
    thread_times: Vec<ThreadBase>,
    /// The previous tick's map and list, cleared and refilled next tick so that their memory is reused.
    spare_instances: Map<InstanceKey, Instance>,
    spare_thread_times: Vec<ThreadBase>,
    /// The index of one instance's previous threads, for a [`Finder`] that needs it (reused, usually empty).
    thread_index: Map<(u64, i64), usize>,
    /// Instances of the last tick whose threads had to be indexed (the others were found in order).
    indexed_instances: u32,
    perf: Option<SystemPerformance>,
    /// A previous snapshot exists, so deltas over the next interval are valid.
    primed: bool,
    last: ProcessTick,
    /// The open `perfy run` roots for the next update, and those of them found alive by the last one.
    runs: Vec<runs::Root>,
    live_runs: Vec<runs::Instance>,
    /// The PID whose row gives [`TickValues::own_threads`]: this process (0, never matched, by default).
    own_pid: u64,
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker {
            own_pid: u64::from(std::process::id()),
            ..Tracker::default()
        }
    }

    /// Forgets every baseline (resume): the next tick has counts but no deltas.
    pub fn reset(&mut self) {
        self.instances.clear();
        self.thread_times.clear();
        self.perf = None;
        self.primed = false;
    }

    /// The per-process data of the last successful tick.
    pub fn last_tick(&self) -> &ProcessTick {
        &self.last
    }

    /// Instances of the last tick whose threads were not all found in the order of the snapshot before, so that
    /// their previous threads were indexed (a cost figure for the tests).
    pub fn indexed_instances(&self) -> u32 {
        self.indexed_instances
    }

    /// The open `perfy run` roots that the next update marks the trees of.
    pub fn set_runs(&mut self, roots: Vec<runs::Root>) {
        self.runs = roots;
    }

    /// The roots of [`Tracker::set_runs`] whose process was in the last snapshot.
    pub fn live_runs(&self) -> &[runs::Instance] {
        &self.live_runs
    }

    /// Derives one tick from `snap`, the class-2 counters and the GPU engine use per PID read with it (`None`:
    /// no GPU data this tick); `dt` is the monotonic interval since the previous successful snapshot in seconds
    /// (`None` for the first). A malformed snapshot is an error and leaves the state unchanged, so the next
    /// tick's deltas span both intervals.
    pub fn update(
        &mut self,
        snap: &ProcessSnapshot<'_>,
        perf: Option<SystemPerformance>,
        gpu: Option<&ByPid>,
        dt: Option<f64>,
    ) -> Result<TickValues, perfy_win::Error> {
        let dt = dt.filter(|d| self.primed && d.is_finite() && *d >= MIN_INTERVAL_S);
        let per_interval = dt.map(|d| d * TIME_UNITS_PER_S);
        let mut instances = std::mem::take(&mut self.spare_instances);
        instances.clear();
        instances.reserve(self.instances.len().saturating_add(32));
        let mut threads = std::mem::take(&mut self.spare_thread_times);
        threads.clear();
        threads.reserve(self.thread_times.len().saturating_add(512));
        let mut rows = Vec::with_capacity(self.instances.len().saturating_add(32));
        let mut indexed = 0u32;
        let mut v = TickValues::default();
        // Busiest thread: (fraction, index of its process in `rows`).
        let mut busiest: Option<(f64, usize)> = None;
        for view in snap.iter() {
            let p = view?;
            let i = p.info;
            if i.pid == 0 {
                continue;
            }
            v.processes = v.processes.saturating_add(1);
            v.threads = v.threads.saturating_add(u64::from(i.thread_count));
            v.handles = v.handles.saturating_add(u64::from(i.handle_count));
            if i.pid == self.own_pid {
                v.own_threads = Some(i.thread_count);
            }
            if v.compressed_bytes == 0 && p.image_name_is(COMPRESSION_IMAGE) {
                v.compressed_bytes = i.working_set;
            }
            let key = (i.pid, i.create_time);
            let cpu_time = i.user_time.saturating_add(i.kernel_time);
            let known = self.instances.get(&key);
            let prev = known.filter(|_| dt.is_some());
            let image = match known {
                Some(known) => Arc::clone(&known.image),
                None => Arc::from(p.image_name()),
            };
            // This instance's threads at the previous snapshot; none for a new instance.
            let before = known
                .and_then(|k| {
                    let end = k.threads.0.checked_add(k.threads.1)?;
                    self.thread_times.get(k.threads.0..end)
                })
                .unwrap_or(&[]);
            let mut finder = Finder::new(before, &mut self.thread_index);
            let first = threads.len();
            let mut max_thread: Option<(f64, u64)> = None;
            let mut saturated = 0u32;
            for t in p.threads() {
                if t.is_ready() {
                    v.ready_threads = v.ready_threads.saturating_add(1);
                }
                let time = t.user_time.saturating_add(t.kernel_time);
                if let Some(per) = per_interval
                    && let Some(d) = finder
                        .find(t.thread_id, t.create_time)
                        .and_then(|p| forward_i64(p, time))
                {
                    let f = d as f64 / per;
                    if f >= SATURATED {
                        saturated = saturated.saturating_add(1);
                    }
                    if max_thread.is_none_or(|(m, _)| f > m) {
                        max_thread = Some((f, t.thread_id));
                    }
                }
                threads.push(ThreadBase {
                    id: t.thread_id,
                    create_time: t.create_time,
                    time,
                });
            }
            let thread_part = (first, threads.len().saturating_sub(first));
            indexed = indexed.saturating_add(u32::from(finder.indexed));
            if let Some((f, _)) = max_thread
                && busiest.is_none_or(|(b, _)| f > b)
            {
                busiest = Some((f, rows.len()));
            }
            rows.push(ProcessRow {
                pid: i.pid,
                create_time: i.create_time,
                parent_pid: i.parent_pid,
                image: Arc::clone(&image),
                cpu_time: prev.and_then(|p| forward_i64(p.cpu_time, cpu_time)),
                working_set: i.working_set,
                private_bytes: i.private_bytes,
                io_read_bytes: prev.and_then(|p| forward_u64(p.read_bytes, i.read_bytes)),
                io_write_bytes: prev.and_then(|p| forward_u64(p.write_bytes, i.write_bytes)),
                threads: i.thread_count,
                max_thread_busy: max_thread.map(|(f, _)| f),
                busiest_thread_id: max_thread.map(|(_, tid)| tid),
                saturated_threads: saturated,
                gpu: process_gpu::of_pid(gpu, i.pid),
                session: Some(i.session_id),
                in_run: false,
                run_render: false,
            });
            instances.insert(
                key,
                Instance {
                    image,
                    cpu_time,
                    read_bytes: i.read_bytes,
                    write_bytes: i.write_bytes,
                    threads: thread_part,
                },
            );
        }
        if let Some(dt) = dt {
            v.max_thread_busy = Some(busiest.map_or(0.0, |(f, _)| f));
            v.saturated_threads = Some(
                busiest
                    .and_then(|(_, r)| rows.get(r))
                    .map_or(0, |r| r.saturated_threads),
            );
            if let (Some(a), Some(b)) = (self.perf, perf) {
                v.context_switches_per_s =
                    Some(rate_u32(a.context_switches, b.context_switches, dt));
                v.system_calls_per_s = Some(rate_u32(a.system_calls, b.system_calls, dt));
            }
        }
        self.live_runs.clear();
        let membership = (!self.runs.is_empty()).then(|| {
            let m = runs::Membership::new(
                rows.iter().map(|r| (r.pid, r.create_time, r.parent_pid)),
                &self.runs,
            );
            self.live_runs = self
                .runs
                .iter()
                .map(|(r, _)| *r)
                .filter(|r| m.alive(r))
                .collect();
            m
        });
        let keep = select_top(&rows, TOP_N);
        let mut other = OtherBucket::default();
        let mut kept = Vec::with_capacity(keep.len());
        let mut next_keep = keep.iter().peekable();
        for (idx, r) in rows.into_iter().enumerate() {
            if next_keep.next_if(|&&k| k == idx).is_some() {
                kept.push(r);
            } else {
                other.absorb(&r);
            }
        }
        if let Some(m) = &membership {
            for r in &mut kept {
                let run = m.run_of(r.pid, r.create_time, r.parent_pid);
                r.in_run = run.is_some();
                r.run_render = run == Some(true);
            }
        }
        kept.sort_unstable_by_key(|r| (r.pid, r.create_time));
        self.last = ProcessTick {
            rows: kept,
            other,
            foreground: None,
        };
        self.spare_instances = std::mem::replace(&mut self.instances, instances);
        self.spare_thread_times = std::mem::replace(&mut self.thread_times, threads);
        self.indexed_instances = indexed;
        self.perf = perf;
        self.primed = true;
        Ok(v)
    }
}

/// Fills the slots of one tick: counts and `mem.compressed` always, rates and thread metrics only with a baseline
/// (RESET otherwise). A thread fraction above 1 (thread times advance in clock ticks) is clamped and flagged.
pub(crate) fn fill(v: &TickValues, slots: &mut Slots) {
    slots.put(S_COUNT, f64::from(v.processes));
    slots.put(S_THREADS, v.threads as f64);
    slots.put(S_HANDLES, v.handles as f64);
    slots.put(S_READY, f64::from(v.ready_threads));
    slots.put(S_COMPRESSED, v.compressed_bytes as f64);
    let rate = |slots: &mut Slots, s: usize, value: Option<f64>| match value {
        Some(x) => slots.put(s, x),
        None => slots.invalid(s, SampleFlags::RESET),
    };
    rate(slots, S_CONTEXT_SWITCHES, v.context_switches_per_s);
    rate(slots, S_SYSTEM_CALLS, v.system_calls_per_s);
    rate(
        slots,
        S_THREAD_SATURATED,
        v.saturated_threads.map(f64::from),
    );
    match v.max_thread_busy {
        Some(f) if f > 1.0 => slots.put_flagged(S_THREAD_MAX, 1.0, SampleFlags::CLAMPED),
        Some(f) => slots.put(S_THREAD_MAX, f),
        None => slots.invalid(S_THREAD_MAX, SampleFlags::RESET),
    }
}

/// The series of this provider, in `SERIES` order.
pub(crate) fn describe_series() -> Result<Vec<SeriesDesc>, ProviderError> {
    SERIES
        .iter()
        .map(|&(metric, on_mem, unit, lsb)| {
            let entity = if on_mem {
                EntityKey::memory()
            } else {
                EntityKey::system()
            };
            desc(metric, entity, SOURCE, unit, SeriesKind::Gauge, lsb)
        })
        .collect()
}

fn construction_error(e: &perfy_win::Error) -> ProviderError {
    match e {
        perfy_win::Error::OsBuildNotAllowed { .. } => ProviderError::Unavailable {
            reason: ReasonCode::OsBuildNotAllowed,
            detail: format!("SystemProcessInformation: {e}"),
        },
        _ => super::unavailable("SystemProcessInformation", e),
    }
}

pub struct ProcessProvider {
    reader: ProcessReader,
    /// `None` when the `GPU Engine` counter cannot be opened: rows then carry no GPU data.
    gpu: Option<ProcessGpu>,
    tracker: Tracker,
    series: Vec<SeriesDesc>,
    /// Monotonic time of the last successful snapshot.
    last_at: Option<Instant>,
}

impl ProcessProvider {
    pub fn new() -> Result<ProcessProvider, ProviderError> {
        let mut reader = ProcessReader::new().map_err(|e| construction_error(&e))?;
        // One snapshot proves the class works here; its data is not kept, so the first sample() is a baseline.
        reader.snapshot().map_err(|e| construction_error(&e))?;
        Ok(ProcessProvider {
            reader,
            gpu: ProcessGpu::new(),
            tracker: Tracker::new(),
            series: describe_series()?,
            last_at: None,
        })
    }

    /// The per-process data of the last successful tick.
    pub fn last_tick(&self) -> &ProcessTick {
        self.tracker.last_tick()
    }
}

impl Provider for ProcessProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.series.clone()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let gpu = self.gpu.as_mut().and_then(ProcessGpu::sample);
        let perf = nt::system_performance().ok();
        let watched = frame_check::watched();
        let before = perfy_win::clock::qpc_now();
        let snap = self
            .reader
            .snapshot()
            .map_err(|e| ProviderError::Transient(e.to_string()))?;
        // The frame capture's target as this snapshot shows it: its check then needs no snapshot of its own.
        if let Some(pid) = watched
            && let Ok(sighting) = frame_check::sight(&snap, pid, before)
        {
            frame_check::record(sighting);
        }
        let now = Instant::now();
        let dt = self.last_at.map(|t| now.duration_since(t).as_secs_f64());
        let open = runs::roots();
        self.tracker.set_runs(open.clone());
        let values = self
            .tracker
            .update(&snap, perf, gpu.as_ref(), dt)
            .map_err(|e| ProviderError::Transient(e.to_string()))?;
        self.last_at = Some(now);
        if let Some(threads) = values.own_threads {
            // The self-cost provider's thread count for this tick (item 259, P-F16).
            super::self_cost::note_own_threads(ctx, threads);
        }
        if !open.is_empty() {
            // Close the roots that were open for this snapshot and whose process has exited.
            let live = self.tracker.live_runs();
            runs::retain(|r| !open.iter().any(|(o, _)| o == r) || live.contains(r));
        }
        let mut slots = Slots::new(self.series.len());
        fill(&values, &mut slots);
        slots.write(out, SampleFlags::SOURCE_ERROR);
        out.put_processes(self.tracker.last_tick().clone());
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::Resume => {
                self.tracker.reset();
                self.last_at = None;
                if let Some(g) = &mut self.gpu {
                    g.reset();
                }
            }
            RuntimeEvent::DeviceChange => {
                if let Some(g) = &mut self.gpu {
                    g.reload_adapters();
                }
            }
            _ => {}
        }
    }
}

/// `crate::provider::Factory` for the process provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(ProcessProvider::new()?))
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
