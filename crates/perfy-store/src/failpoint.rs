//! Failpoints: named points in the write path where a test can make the process exit abruptly, to check
//! that recovery never loses an acknowledged sample nor restores one twice (storage.md §14).
//!
//! They exist only in this crate's own test binary and in builds with the cargo feature `failpoints`, which
//! is refused in release builds (`debug_assertions` off). Everywhere else [`hit`] is an empty inline
//! function. A point is armed by the environment variable `PERFY_FAILPOINT=<name>` (exit at the first hit)
//! or `PERFY_FAILPOINT=<name>@<n>` (exit at the n-th hit); the process then exits at once with
//! [`EXIT_CODE`], without running destructors or closing the database, like a crash.

#[cfg(all(feature = "failpoints", not(debug_assertions)))]
compile_error!("the `failpoints` feature must never be enabled in a release build");

/// The environment variable that arms a failpoint.
pub const ENV: &str = "PERFY_FAILPOINT";
/// Exit code of a process stopped by a failpoint.
pub const EXIT_CODE: i32 = 86;

/// Before the commit of a stage row (the row must not exist after the crash).
pub const STAGE_BEFORE_COMMIT: &str = "stage.before_commit";
/// After the commit of a stage row, before the writer updates its memory.
pub const STAGE_AFTER_COMMIT: &str = "stage.after_commit";
/// Inside the seal transaction, between the inserts and the deletion of the covered stage rows.
pub const SEAL_BEFORE_DELETE: &str = "seal.before_delete";
/// After the commit of a seal, before the writer drops the sealed samples from memory.
pub const SEAL_AFTER_COMMIT: &str = "seal.after_commit";

/// After the commit of a batch of rollups, before the next batch (the job's cursor is committed with it).
pub const ROLLUP_MID: &str = "rollup.after_batch";
/// Inside a retention transaction, after the deletions and before the commit.
pub const RETENTION_MID: &str = "retention.before_commit";
/// Inside the retention transaction of one day's hour rollups (history tier, #87), before the commit.
pub const RETENTION_L2_MID: &str = "retention.l2.before_commit";
/// Inside the retention transaction of one day's events, sessions, episodes and process aggregates (history
/// tier, #87), before the commit.
pub const RETENTION_HISTORY_MID: &str = "retention.history.before_commit";
/// Inside a compaction transaction, after the 4 h rows are replaced and before the commit.
pub const COMPACT_MID: &str = "compact.before_commit";
/// Inside a migration transaction (a blob rewrite batch or a schema step), before its commit.
pub const MIGRATE_BEFORE_COMMIT: &str = "migrate.before_commit";
/// After one step of the incremental vacuum.
pub const VACUUM_MID: &str = "vacuum.after_step";
/// Inside the transaction of one day's process aggregates, before the commit.
pub const PROC_DAY_MID: &str = "proc_day.before_commit";
/// Before the commit of one day's label rollups (M6b).
pub const LABEL_ROLLUP_MID: &str = "label_rollup.before_commit";
/// Inside the transaction of one relabelled block (RELABEL, DEC-153), before the commit.
pub const RELABEL_BEFORE_COMMIT: &str = "relabel.before_commit";
/// Inside the transaction of one repaired day of the Ryzen Master records (item 301), before the commit.
pub const REPAIR_BEFORE_COMMIT: &str = "repair.before_commit";

/// Inside the transaction that repairs a table's damaged keys (item 635), after its index is rebuilt.
pub const KEY_REPAIR_MID: &str = "key_repair.after_reindex";

/// The failpoints of the write path (the writer's crash harness).
pub const WRITE_PATH: [&str; 4] = [
    STAGE_BEFORE_COMMIT,
    STAGE_AFTER_COMMIT,
    SEAL_BEFORE_DELETE,
    SEAL_AFTER_COMMIT,
];

/// The failpoints of the daily jobs.
pub const JOBS: [&str; 6] = [
    ROLLUP_MID,
    COMPACT_MID,
    PROC_DAY_MID,
    LABEL_ROLLUP_MID,
    RETENTION_MID,
    VACUUM_MID,
];

/// The failpoints of the history-tier retention (#87): reached only with a bounded `JobPolicy::history_days`.
pub const HISTORY_JOBS: [&str; 2] = [RETENTION_L2_MID, RETENTION_HISTORY_MID];

/// Every failpoint name.
pub const ALL: [&str; 16] = [
    STAGE_BEFORE_COMMIT,
    STAGE_AFTER_COMMIT,
    SEAL_BEFORE_DELETE,
    SEAL_AFTER_COMMIT,
    ROLLUP_MID,
    COMPACT_MID,
    RETENTION_MID,
    VACUUM_MID,
    PROC_DAY_MID,
    LABEL_ROLLUP_MID,
    MIGRATE_BEFORE_COMMIT,
    RELABEL_BEFORE_COMMIT,
    REPAIR_BEFORE_COMMIT,
    RETENTION_L2_MID,
    RETENTION_HISTORY_MID,
    KEY_REPAIR_MID,
];

#[cfg(any(test, feature = "failpoints"))]
mod armed {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// The armed point and the hit at which it fires.
    fn armed() -> Option<&'static (String, u64)> {
        static ARMED: OnceLock<Option<(String, u64)>> = OnceLock::new();
        ARMED
            .get_or_init(|| parse(&std::env::var(super::ENV).ok()?))
            .as_ref()
    }

    /// Parses `name` or `name@n` (n ≥ 1).
    pub(super) fn parse(text: &str) -> Option<(String, u64)> {
        let (name, n) = match text.split_once('@') {
            Some((name, n)) => (name, n.parse().ok().filter(|n| *n >= 1)?),
            None => (text, 1),
        };
        super::ALL.contains(&name).then(|| (name.to_owned(), n))
    }

    pub fn hit(name: &str) {
        // BC-660: a point missing from ALL could never be armed; every test that reaches it fails instead.
        assert!(
            super::ALL.contains(&name),
            "failpoint {name} is not registered in failpoint::ALL"
        );
        static HITS: AtomicU64 = AtomicU64::new(0);
        if let Some((armed, at)) = armed()
            && armed == name
            && HITS.fetch_add(1, Ordering::SeqCst) + 1 == *at
        {
            std::process::exit(super::EXIT_CODE);
        }
    }
}

/// Exits the process if `name` is the armed failpoint and this is the hit it waits for.
#[cfg(any(test, feature = "failpoints"))]
pub fn hit(name: &str) {
    armed::hit(name);
}

/// Failpoints are compiled out: nothing happens.
#[cfg(not(any(test, feature = "failpoints")))]
#[inline(always)]
pub fn hit(_name: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arming_accepts_known_names_and_hit_counts() {
        assert_eq!(
            armed::parse("stage.after_commit"),
            Some((STAGE_AFTER_COMMIT.to_owned(), 1))
        );
        assert_eq!(
            armed::parse("seal.before_delete@3"),
            Some((SEAL_BEFORE_DELETE.to_owned(), 3))
        );
        assert_eq!(armed::parse("seal.before_delete@0"), None);
        assert_eq!(armed::parse("seal.before_delete@x"), None);
        assert_eq!(armed::parse("unknown"), None);
    }

    /// The test process itself never arms a point: hits do nothing.
    #[test]
    fn an_unarmed_point_does_nothing() {
        for name in ALL {
            hit(name);
        }
    }
}
