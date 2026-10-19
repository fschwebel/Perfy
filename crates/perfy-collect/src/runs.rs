//! Open `perfy run` trees (DEC-99 item 4, advisor.md §12.3): the roots that `perfy run` named in its start marks,
//! and the rule that puts a process in a run's tree.
//!
//! `perfy run` names itself (PID and CreateTime) as the root of the command's tree in its marks; the collector
//! checks that the root is the pipe's client process, opens the root at the start mark ([`open`]) and closes
//! it at the stop mark ([`close`]). The process provider reads the open roots every tick ([`roots`]), marks
//! the rows of the processes in their trees ([`Membership`]) and drops the roots whose process has exited
//! ([`retain`]), so a run whose stop mark never came (a killed `perfy run`) does not stay open.
//!
//! Tree rule: a process is in a run when it is a root, or when its parent is: the parent is the process of
//! the parent PID in the same snapshot whose CreateTime is not after the child's (a reused PID is a newer
//! process and is not the parent). The walk follows at most [`MAX_DEPTH`] parents.
//!
//! The roots live in one process-wide table, shared by the IPC sessions that receive the marks and the
//! sampling thread; it holds at most [`MAX_ROOTS`] roots (the oldest is dropped).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// Open roots at most.
pub const MAX_ROOTS: usize = 64;
/// Parents followed at most from a process to a root.
pub const MAX_DEPTH: usize = 64;

/// A process instance: (PID, CreateTime).
pub type Instance = (u64, i64);

static ROOTS: Mutex<Vec<Instance>> = Mutex::new(Vec::new());

fn with_roots<T>(f: impl FnOnce(&mut Vec<Instance>) -> T) -> T {
    let mut roots = ROOTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut roots)
}

/// Opens the tree of `root` (a start mark of `perfy run`).
pub fn open(root: Instance) {
    with_roots(|roots| {
        if !roots.contains(&root) {
            if roots.len() >= MAX_ROOTS {
                roots.remove(0);
            }
            roots.push(root);
        }
    });
}

/// Closes the tree of `root` (a stop mark of `perfy run`).
pub fn close(root: Instance) {
    with_roots(|roots| roots.retain(|r| *r != root));
}

/// The open roots, oldest first.
pub fn roots() -> Vec<Instance> {
    with_roots(|roots| roots.clone())
}

/// Keeps the roots for which `alive` holds (the provider: the root's process is in the snapshot).
pub fn retain(alive: impl Fn(&Instance) -> bool) {
    with_roots(|roots| roots.retain(|r| alive(r)));
}

/// The processes of one snapshot, for the tree rule.
#[derive(Debug, Default)]
pub struct Membership {
    /// PID → (CreateTime, parent PID).
    by_pid: HashMap<u64, (i64, u64)>,
    roots: HashSet<Instance>,
}

impl Membership {
    /// The snapshot's processes as (PID, CreateTime, parent PID), and the open roots.
    pub fn new(
        processes: impl IntoIterator<Item = (u64, i64, u64)>,
        roots: &[Instance],
    ) -> Membership {
        Membership {
            by_pid: processes
                .into_iter()
                .map(|(pid, ct, parent)| (pid, (ct, parent)))
                .collect(),
            roots: roots.iter().copied().collect(),
        }
    }

    /// Whether no root is open.
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Whether the root is in the snapshot (its process is alive).
    pub fn alive(&self, root: &Instance) -> bool {
        self.by_pid
            .get(&root.0)
            .is_some_and(|(ct, _)| *ct == root.1)
    }

    /// Whether the process `(pid, create_time)` with parent PID `parent` is in an open run's tree.
    pub fn in_run(&self, pid: u64, create_time: i64, parent: u64) -> bool {
        if self.roots.is_empty() {
            return false;
        }
        let (mut pid, mut ct, mut parent) = (pid, create_time, parent);
        for _ in 0..MAX_DEPTH {
            if self.roots.contains(&(pid, ct)) {
                return true;
            }
            match self.by_pid.get(&parent) {
                Some(&(pct, pparent)) if parent != pid && pct <= ct => {
                    pid = parent;
                    ct = pct;
                    parent = pparent;
                }
                _ => return false,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// perfy (10) → cmd (11) → cargo (12) → rustc (13); 20 is unrelated; 30 reuses the PID of an exited parent
    /// of 31 but was created after 31.
    fn snapshot() -> Vec<(u64, i64, u64)> {
        vec![
            (4, 1, 0),
            (10, 100, 4),
            (11, 101, 10),
            (12, 102, 11),
            (13, 150, 12),
            (20, 50, 4),
            (31, 200, 30),
            (30, 300, 10),
        ]
    }

    #[test]
    fn the_root_and_its_descendants_are_in_the_run() {
        let m = Membership::new(snapshot(), &[(10, 100)]);
        for (pid, ct, parent) in [(10, 100, 4), (11, 101, 10), (12, 102, 11), (13, 150, 12)] {
            assert!(m.in_run(pid, ct, parent), "{pid}");
        }
        assert!(!m.in_run(20, 50, 4), "unrelated");
        assert!(!m.in_run(4, 1, 0), "the root's parent");
    }

    #[test]
    fn a_reused_pid_is_never_a_parent_or_the_root() {
        let m = Membership::new(snapshot(), &[(10, 100)]);
        assert!(
            !m.in_run(31, 200, 30),
            "PID 30 was created after its child: another process"
        );
        let other_root = Membership::new(snapshot(), &[(10, 99)]);
        assert!(
            !other_root.in_run(13, 150, 12),
            "the root's CreateTime differs"
        );
        assert!(!other_root.alive(&(10, 99)));
        assert!(other_root.alive(&(20, 50)));
    }

    #[test]
    fn without_roots_nothing_is_in_a_run_and_cycles_end() {
        assert!(!Membership::new(snapshot(), &[]).in_run(13, 150, 12));
        let cycle = Membership::new(vec![(1, 5, 2), (2, 5, 1)], &[(9, 9)]);
        assert!(
            !cycle.in_run(1, 5, 2),
            "a parent cycle ends after MAX_DEPTH"
        );
    }

    /// The table of open roots (one test touches it: the table is process-wide).
    #[test]
    fn roots_open_close_and_are_bounded() {
        for i in 0..(MAX_ROOTS as u64 + 2) {
            open((i, 1));
        }
        open((5, 1));
        let r = roots();
        assert_eq!(r.len(), MAX_ROOTS);
        assert_eq!(r.first(), Some(&(2, 1)), "the oldest are dropped");
        close((5, 1));
        assert!(!roots().contains(&(5, 1)));
        retain(|r| r.0 < 10);
        assert_eq!(roots().len(), 7);
        retain(|_| false);
        assert!(roots().is_empty());
    }
}
