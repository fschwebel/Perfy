//! The programs that hold GPU memory, named in the window (item 434): the series `gpu.proc.first.pid` and
//! `gpu.proc.second.pid` carry process IDs, which mean nothing to a reader ("Largest GPU memory user 2328"). The
//! window looks the image of each ID up as the signed-in user ([`crate::ui::local::Local::image_names`],
//! [`names_of`] over `perfy_win::nt::process_image_name`: `NtQuerySystemInformation` class 88, one process at a time,
//! none opened) and shows "ollama.exe", or "process 2328" when the name cannot be read (a process that has ended, an ID
//! that names no process, an unsupported Windows build).
//!
//! The names stay in the window's memory. Each image path is cut to its file name as soon as it is read (a path can
//! hold the user's name); the hardware report's allow-list keeps per-program series out (`cli::hwreadings`), and
//! nothing here is stored, sent or written. The names are read when the IDs change and at most every [`REFRESH_US`]
//! otherwise, never faster than every [`MIN_GAP_US`], with at most [`MAX_PIDS`] lookups (item 508: a snapshot of every
//! process and thread, about 1 MB and 5 to 6 ms, was read before).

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

/// The System process's ID. It has no image file, so class 88 gives it an empty path (measured on 2026-12-20): it is
/// named "System", the name Windows lists it under, without a lookup.
pub const SYSTEM_PID: u64 = 4;

/// `STATUS_INVALID_CID`: no process has the ID looked up (it has ended, or there was never one).
const NO_SUCH_PROCESS: u32 = 0xC000_000B;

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

/// The file name of an image path (`\Device\HarddiskVolume3\Program Files\Ollama\ollama.exe` gives `ollama.exe`): the
/// text after its last `\` or `/`, the whole text without one.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The image names of at most [`MAX_PIDS`] of `pids`, from `look_up`, which reads the image path of one process by its
/// ID (`perfy_win::nt::process_image_name` in the window). Each path is cut to its file name at once, so no path is
/// kept. [`SYSTEM_PID`] is named "System" without a lookup. An ID that is not a multiple of 4 is not looked up: Windows
/// ignores the two low bits of a process ID, so a lookup of 2329 would name process 2328 (BC-3340). An ID whose lookup
/// fails, or whose name is empty, is left out, and the window shows "process <id>" for it. `Err` says why no name could
/// be read: a Windows build outside the checked layouts, or a failure other than an ended process while no name was
/// read.
pub fn names_of(
    pids: &[u64],
    mut look_up: impl FnMut(u64) -> perfy_win::Result<String>,
) -> Result<Vec<(u64, String)>, String> {
    let mut found = Vec::new();
    let mut failed = None;
    for &pid in pids.iter().take(MAX_PIDS) {
        if pid == SYSTEM_PID {
            found.push((pid, "System".to_owned()));
            continue;
        }
        if !pid.is_multiple_of(4) {
            continue;
        }
        match look_up(pid) {
            Ok(path) => {
                let name = file_name(&path);
                if !name.is_empty() {
                    found.push((pid, name.to_owned()));
                }
            }
            Err(e @ perfy_win::Error::OsBuildNotAllowed { .. }) => return Err(e.to_string()),
            Err(e) if e.code() == Some((perfy_win::CodeKind::NtStatus, NO_SUCH_PROCESS)) => {}
            Err(e) => {
                failed.get_or_insert(e);
            }
        }
    }
    match failed {
        Some(e) if found.is_empty() => Err(e.to_string()),
        _ => Ok(found),
    }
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

    /// The NT path of a process, as class 88 gives it, for the lookups of [`names_of`].
    fn path(name: &str) -> perfy_win::Result<String> {
        Ok(format!(
            r"\Device\HarddiskVolume3\Program Files\Some App\{name}"
        ))
    }

    /// Item 508: an image path is cut to its file name; a name without a folder is kept, and a path that ends with a
    /// separator has no name.
    #[test]
    fn an_image_path_is_cut_to_its_file_name() {
        let cut: Vec<&str> = [
            r"\Device\HarddiskVolume3\Program Files\Ollama\ollama.exe",
            "C:/Games/game.exe",
            "Registry",
            r"\Device\HarddiskVolume3\Folder\",
            "",
        ]
        .into_iter()
        .map(file_name)
        .collect();
        assert_eq!(cut, ["ollama.exe", "game.exe", "Registry", "", ""]);
    }

    /// Item 508: whatever the number of IDs asked for, at most MAX_PIDS lookups are made, for the first IDs.
    #[test]
    fn at_most_eight_ids_are_looked_up() {
        let pids: Vec<u64> = (1..=12).map(|n| n * 1000).collect();
        let mut asked = Vec::new();
        let named = names_of(&pids, |pid| {
            asked.push(pid);
            path("app.exe")
        })
        .unwrap();
        assert_eq!(
            (asked.as_slice(), named.len()),
            (&pids[..MAX_PIDS], MAX_PIDS)
        );
    }

    /// Item 508: the names are file names in the order of the IDs, no path kept.
    #[test]
    fn the_names_are_the_file_names_of_the_paths() {
        let named = names_of(&[2328, 4100], |pid| {
            path(if pid == 2328 {
                "ollama.exe"
            } else {
                "chrome.exe"
            })
        })
        .unwrap();
        assert_eq!(
            named,
            [
                (2328, "ollama.exe".to_owned()),
                (4100, "chrome.exe".to_owned())
            ]
        );
    }

    /// BC-3340: an ID that is not a multiple of 4 is not looked up (Windows would answer with the process whose ID
    /// differs in the two low bits), and the System process is named without a lookup (its path is empty).
    #[test]
    fn the_system_process_and_ids_that_are_no_process_ids_are_not_looked_up() {
        let mut asked = Vec::new();
        let named = names_of(&[SYSTEM_PID, 2329, 2330, 2331, 2332], |pid| {
            asked.push(pid);
            path("app.exe")
        })
        .unwrap();
        assert_eq!(
            (asked, named),
            (
                vec![2332],
                vec![
                    (SYSTEM_PID, "System".to_owned()),
                    (2332, "app.exe".to_owned())
                ]
            )
        );
    }

    /// Item 508: a process that has ended is left out without a failure; an empty path names nothing.
    #[test]
    fn an_ended_process_and_an_empty_path_are_left_out_without_a_failure() {
        let named = names_of(&[2328, 4100, 4104], |pid| match pid {
            2328 => Err(perfy_win::Error::nt(
                "NtQuerySystemInformation",
                NO_SUCH_PROCESS.cast_signed(),
            )),
            4100 => Ok(String::new()),
            _ => path("app.exe"),
        });
        assert_eq!(named, Ok(vec![(4104, "app.exe".to_owned())]));
    }

    /// Item 508: on a Windows build outside the checked layouts nothing is named and the reason is given, as the
    /// snapshot read gave it before.
    #[test]
    fn an_unchecked_windows_build_names_nothing_and_says_why() {
        let named = names_of(&[SYSTEM_PID, 2328], |_| {
            Err(perfy_win::Error::OsBuildNotAllowed { build: 99_999 })
        });
        assert_eq!(
            named,
            Err("OS build 99999 is not on the layout allow-list".to_owned())
        );
    }

    /// Item 508: another failure is given as the reason when no name was read, and leaves only its own ID unnamed
    /// when others were.
    #[test]
    fn another_failure_is_the_reason_only_when_no_name_was_read() {
        let denied = || {
            Err(perfy_win::Error::nt(
                "NtQuerySystemInformation",
                0xC000_0022_u32.cast_signed(),
            ))
        };
        let alone = names_of(&[2328], |_| denied());
        let beside = names_of(&[2328, 4100], |pid| {
            if pid == 2328 {
                denied()
            } else {
                path("app.exe")
            }
        });
        assert_eq!(
            (alone, beside),
            (
                Err("NtQuerySystemInformation failed: ntstatus 0xC0000022".to_owned()),
                Ok(vec![(4100, "app.exe".to_owned())])
            )
        );
    }
}
