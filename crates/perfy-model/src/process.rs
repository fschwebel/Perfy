//! Per-process records (docs/design/sensors.md §4.2, storage.md §5): processes are not series. Each tick of the
//! process provider gives a [`ProcessTick`], the union of the top [`TOP_N`] processes by CPU time, private bytes,
//! I/O bytes and GPU engine use plus an "other" bucket, with instances keyed by (PID, CreateTime) so that a reused PID is a new
//! instance. The runtime carries it next to the group frame of the same tick as a [`ProcessSection`]; the store
//! keeps it in its process tables.
//!
//! Privacy (DEC-80): a row holds the image name only (for example `cargo.exe`), never a path or a command line.

use crate::frame::GroupId;
use crate::time::Timestamp;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Processes kept per resource and tick (docs/design/analytics.md §10).
pub const TOP_N: usize = 8;
/// Resources ranked for the union: CPU time, private bytes, I/O bytes, GPU engine use (M8.12).
pub const RESOURCES: usize = 4;
/// Rows of one tick at most: the union of the top [`TOP_N`] of every resource.
pub const MAX_ROWS: usize = TOP_N * RESOURCES;
/// GPU engine use below this (busiest class, fraction of the engine) does not rank a process for the GPU: no
/// workload rule reads less than 5 % (analytics.md §4) [P].
pub const GPU_RANK_MIN: f64 = 0.01;

/// GPU engine use of one process over the tick (PDH `GPU Engine`, sensors.md §4.2 and §5.2): per engine class,
/// the busiest engine of that class the process ran work on, over the hardware render adapters, as a fraction
/// of that engine's time (0-1). The classes are those the workload rules read (analytics.md §4): 3D, Compute and
/// Video Codec (decode, encode and JPEG engines included).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuUse {
    pub util_3d: f64,
    pub util_compute: f64,
    pub util_video_codec: f64,
}

impl GpuUse {
    /// The busiest of the three classes (ranks the process for the GPU resource).
    pub fn busiest(&self) -> f64 {
        self.util_3d
            .max(self.util_compute)
            .max(self.util_video_codec)
    }
}

/// One process of a tick's top-N union. Times in 100 ns units, sizes in bytes; deltas cover the interval since the
/// previous snapshot and are `None` (RESET) for a new instance, after resume or when a counter went backwards.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRow {
    pub pid: u64,
    /// CreateTime (100 ns since 1601): with the PID, the identity of the instance.
    pub create_time: i64,
    pub parent_pid: u64,
    /// Image name only (for example `cargo.exe`): no path, no command line.
    pub image: Arc<str>,
    pub cpu_time: Option<i64>,
    pub working_set: u64,
    pub private_bytes: u64,
    pub io_read_bytes: Option<u64>,
    pub io_write_bytes: Option<u64>,
    pub threads: u32,
    /// CPU fraction of the process's busiest thread (of one logical processor), and that thread's ID (CPU_1T
    /// reports it, analytics.md §10).
    pub max_thread_busy: Option<f64>,
    pub busiest_thread_id: Option<u64>,
    /// Threads at or above the saturation threshold (`k`, analytics.md §5.1).
    pub saturated_threads: u32,
    /// The Windows session of the process (class 5 `SessionId`; 0 for services), M8.19: only a process of the
    /// agent's own session can be the frame-timing target. `None` when unknown (rows of traces before version 5).
    /// Not stored.
    pub session: Option<u32>,
    /// In the process tree of an open `perfy run` (DEC-99 item 4): the process is the root that `perfy run`
    /// named in its start mark or one of its descendants (parent PID with a CreateTime not after the child's,
    /// over the whole process snapshot). The classifier tags such a process BUILD, or RENDER with [`ProcessRow::run_render`].
    /// Stored.
    pub in_run: bool,
    /// The run of [`ProcessRow::in_run`] was started with `perfy run --workload render` (DEC-172): the classifier
    /// tags the process RENDER instead of BUILD. Only meaningful with `in_run`. Stored.
    pub run_render: bool,
    /// GPU engine use over the tick; `None` without GPU data (PDH unavailable, the first sample after start or
    /// resume, or a process whose engine counters had no valid value yet). A process without any GPU engine
    /// instance used no GPU: zero, not `None`.
    pub gpu: Option<GpuUse>,
}

impl ProcessRow {
    /// I/O bytes read and written over the interval (0 without a delta).
    pub fn io_bytes(&self) -> u64 {
        self.io_read_bytes
            .unwrap_or(0)
            .saturating_add(self.io_write_bytes.unwrap_or(0))
    }

    /// The instance key: (PID, CreateTime).
    pub fn key(&self) -> (u64, i64) {
        (self.pid, self.create_time)
    }
}

/// What the processes outside the union used, so that shares can be computed against the total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OtherBucket {
    pub processes: u32,
    pub cpu_time: i64,
    pub private_bytes: u64,
    pub io_bytes: u64,
}

impl OtherBucket {
    /// Adds a row that is not kept.
    pub fn absorb(&mut self, row: &ProcessRow) {
        self.processes = self.processes.saturating_add(1);
        self.cpu_time = self
            .cpu_time
            .saturating_add(row.cpu_time.unwrap_or(0).max(0));
        self.private_bytes = self.private_bytes.saturating_add(row.private_bytes);
        self.io_bytes = self.io_bytes.saturating_add(row.io_bytes());
    }
}

/// Per-process data of one tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessTick {
    /// At most [`MAX_ROWS`] rows, each instance once.
    pub rows: Vec<ProcessRow>,
    pub other: OtherBucket,
    /// The instance (PID, CreateTime) of the active session's foreground process, when it is one of the rows
    /// (M8.13: the collector resolves the agent's foreground image name among the rows, DEC-80, DEC-100 item 4).
    pub foreground: Option<(u64, i64)>,
}

impl ProcessTick {
    /// Enforces the bounds: a row whose instance already appeared is dropped, the rows after the first
    /// [`MAX_ROWS`] are folded into the "other" bucket, and a foreground that names no remaining row is
    /// cleared. Returns the number of rows removed.
    pub fn bound(&mut self) -> usize {
        let before = self.rows.len();
        let mut seen = BTreeSet::new();
        self.rows.retain(|r| seen.insert(r.key()));
        if self.rows.len() > MAX_ROWS {
            for row in self.rows.drain(MAX_ROWS..) {
                self.other.absorb(&row);
            }
        }
        if self
            .foreground
            .is_some_and(|k| !self.rows.iter().any(|r| r.key() == k))
        {
            self.foreground = None;
        }
        before - self.rows.len()
    }
}

/// The analytics idle gate's verdict for a tick (analytics.md §8 a). The store keeps process rows every second
/// while ACTIVE and on a 10 s grid while IDLE; `Unknown` (no gate ran) keeps every second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Unknown,
    Active,
    Idle,
}

/// The process rows of one tick, carried next to the group frame of the same tick.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSection {
    pub group: GroupId,
    pub tick: Timestamp,
    /// The keep hint for idle thinning.
    pub activity: Activity,
    pub data: ProcessTick,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u64, cpu: i64) -> ProcessRow {
        ProcessRow {
            pid,
            create_time: 1_000 + pid as i64,
            parent_pid: 4,
            image: Arc::from("cargo.exe"),
            cpu_time: Some(cpu),
            working_set: 10,
            private_bytes: 20,
            io_read_bytes: Some(1),
            io_write_bytes: Some(2),
            threads: 3,
            max_thread_busy: Some(0.5),
            busiest_thread_id: Some(9),
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        }
    }

    #[test]
    fn bound_folds_rows_beyond_the_maximum_into_other() {
        let mut tick = ProcessTick {
            rows: (0..MAX_ROWS as u64 + 6).map(|p| row(p, 100)).collect(),
            other: OtherBucket {
                processes: 2,
                cpu_time: 5,
                private_bytes: 7,
                io_bytes: 1,
            },
            foreground: None,
        };
        assert_eq!(tick.bound(), 6);
        assert_eq!(tick.rows.len(), MAX_ROWS);
        assert_eq!(tick.rows.last().map(|r| r.pid), Some(MAX_ROWS as u64 - 1));
        assert_eq!(
            tick.other,
            OtherBucket {
                processes: 8,
                cpu_time: 605,
                private_bytes: 127,
                io_bytes: 19,
            }
        );
    }

    #[test]
    fn bound_clears_a_foreground_that_names_no_kept_row() {
        let mut tick = ProcessTick {
            rows: (0..MAX_ROWS as u64 + 1).map(|p| row(p, 100)).collect(),
            other: OtherBucket::default(),
            foreground: Some((3, 1_003)),
        };
        tick.bound();
        assert_eq!(tick.foreground, Some((3, 1_003)), "a kept row");
        tick.foreground = Some((3, 9));
        tick.bound();
        assert_eq!(tick.foreground, None, "another instance of the PID");
        let mut folded = ProcessTick {
            rows: (0..MAX_ROWS as u64 + 1).map(|p| row(p, 100)).collect(),
            other: OtherBucket::default(),
            foreground: Some((MAX_ROWS as u64, 1_000 + MAX_ROWS as i64)),
        };
        folded.bound();
        assert_eq!(folded.foreground, None, "the row was folded into other");
    }

    #[test]
    fn bound_drops_repeated_instances() {
        let mut tick = ProcessTick {
            rows: vec![row(1, 5), row(2, 6), row(1, 7)],
            other: OtherBucket::default(),
            foreground: None,
        };
        assert_eq!(tick.bound(), 1);
        assert_eq!(
            tick.rows
                .iter()
                .map(|r| (r.pid, r.cpu_time))
                .collect::<Vec<_>>(),
            [(1, Some(5)), (2, Some(6))]
        );
        assert_eq!(
            tick.other,
            OtherBucket::default(),
            "a repeat is not counted twice"
        );
    }
}
