//! The programs that hold GPU memory, named in the window (item 434): the series `gpu.proc.first.pid` and
//! `gpu.proc.second.pid` carry process IDs, which mean nothing to a reader ("Largest GPU memory user 2328"). The
//! window reads the image name of each ID from a process snapshot of Windows as the signed-in user
//! ([`crate::ui::local::Local::image_names`], `perfy_win::nt::image_names`) and shows "ollama.exe", or "process 2328"
//! when the name cannot be read (no snapshot, an unsupported Windows build, a process that has ended).
//!
//! The names stay in the window's memory. The hardware report's allow-list keeps per-program series out
//! (`cli::hwreadings`), and nothing here is stored, sent or written. The snapshot is read when the IDs change and
//! at most every [`REFRESH_US`] otherwise, never faster than every [`MIN_GAP_US`] (a process list is about 1 MB).

use crate::ui::local::Local;
use crate::ui::model::Model;
use perfy_model::time::Timestamp;
use std::collections::BTreeMap;

/// The series whose values are the IDs of the programs that hold GPU memory.
pub const PID_METRICS: [&str; 2] = ["gpu.proc.first.pid", "gpu.proc.second.pid"];

/// The most IDs asked for at once (two per GPU adapter, a handful of adapters).
pub const MAX_PIDS: usize = 8;

/// How long a name read is kept while the IDs stay the same, µs: a process can end and its ID be reused.
pub const REFRESH_US: i64 = 10_000_000;

/// The longest name shown, in bytes (a longer one is cut by `sanitize::text`).
pub const MAX_NAME: usize = 40;

/// The shortest time between two reads, µs, whatever changed.
pub const MIN_GAP_US: i64 = 2_000_000;

/// The names read for the IDs asked for, and why a read failed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuUsers {
    names: BTreeMap<u64, String>,
    asked: Vec<u64>,
    read_at: Option<Timestamp>,
    failed: Option<String>,
}

impl GpuUsers {
    /// The image name read for process `pid`; `None` when it was not read.
    pub fn name(&self, pid: u64) -> Option<&str> {
        self.names.get(&pid).map(String::as_str)
    }

    /// What the window shows for process `pid`: its image name, else "process 2328".
    pub fn label(&self, pid: u64) -> String {
        self.name(pid)
            .map_or_else(|| format!("process {pid}"), str::to_owned)
    }

    /// Why the last read failed, in words; `None` when it did not fail (or nothing was read).
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }
}

/// The process ID a series value stands for: a finite whole number from 1 up to the range of an exact `f64`.
pub fn pid_of(value: f64) -> Option<u64> {
    (value.is_finite() && (1.0..9.0e15).contains(&value) && value.fract() == 0.0)
        .then_some(value as u64)
}

/// The IDs of the programs that hold GPU memory now ([`PID_METRICS`] on every adapter), sorted, each once, at most
/// [`MAX_PIDS`].
pub fn pids(model: &Model) -> Vec<u64> {
    let mut found: Vec<u64> = PID_METRICS
        .iter()
        .flat_map(|metric| model.series_of(metric))
        .filter_map(|s| model.last_value(s.id))
        .filter_map(pid_of)
        .collect();
    found.sort_unstable();
    found.dedup();
    found.truncate(MAX_PIDS);
    found
}

/// Reads the names of the IDs the model holds now when they changed, or the last read is older than
/// [`REFRESH_US`], and not within [`MIN_GAP_US`] of it. Nothing is read while no series holds an ID. A failed read
/// leaves the IDs without names, with its reason ([`GpuUsers::failure`]); the window keeps drawing.
pub fn refresh(model: &mut Model, local: &dyn Local, now: Timestamp) {
    let wanted = pids(model);
    if wanted.is_empty() {
        return;
    }
    let state = &model.gpu_users;
    if let Some(at) = state.read_at {
        let age = now.micros().saturating_sub(at.micros());
        let changed = state.asked != wanted;
        if age < MIN_GAP_US || (!changed && age < REFRESH_US) {
            return;
        }
    }
    let (names, failed) = match local.image_names(&wanted) {
        Ok(read) => (
            read.into_iter()
                .filter(|(pid, _)| wanted.contains(pid))
                .map(|(pid, name)| (pid, perfy_model::sanitize::text(&name, MAX_NAME)))
                .filter(|(_, name)| !name.is_empty())
                .collect(),
            None,
        ),
        Err(why) => (
            BTreeMap::new(),
            Some(perfy_model::sanitize::text(&why, 160)),
        ),
    };
    model.gpu_users = GpuUsers {
        names,
        asked: wanted,
        read_at: Some(now),
        failed,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_positive_process_ids_are_ids() {
        assert_eq!(pid_of(2328.0), Some(2328));
        for bad in [0.0, -1.0, 1.5, f64::NAN, f64::INFINITY, 1.0e16, f64::MIN] {
            assert_eq!(pid_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_process_without_a_name_reads_as_process_and_its_id() {
        let mut users = GpuUsers::default();
        assert_eq!(users.label(2328), "process 2328");
        users.names.insert(2328, "ollama.exe".to_owned());
        assert_eq!(users.label(2328), "ollama.exe");
        assert_eq!(users.label(44), "process 44");
        assert_eq!(users.name(44), None);
    }
}
