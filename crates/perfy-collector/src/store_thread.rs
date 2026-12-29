//! The writer thread of the console host: the store's writer thread (`perfy_store::writer_thread`, the
//! only owner of the write connection) with the host's settings, and its status line.
//!
//! The store's thread applies frames from a bounded queue, answers status requests, and runs the
//! maintenance (`seal_due` for idle groups, the daily job when it is due) at start and every
//! [`MAINTENANCE_EVERY`] on the clock it is given (storage.md §6 and §10); a replay at maximum speed runs it at start
//! only ([`Cadence::AtStart`]). On shutdown it commits what is pending as a last stage row.

use crate::format;
use perfy_model::time::{Clock, Timestamp};
use perfy_store::jobs::JobPolicy;
use perfy_store::retention::Grace;
use perfy_store::writer::Writer;
use perfy_store::writer_thread::{self, ThreadConfig, WriterHandle, WriterStatus};
use std::sync::Arc;
use std::time::Duration;

/// Time between two maintenance passes.
pub const MAINTENANCE_EVERY: Duration = Duration::from_secs(60);
/// Commands queued before a sender blocks.
pub const QUEUE_CAPACITY: usize = 1024;
/// How long a status request waits for the writer thread (busy during a long daily job).
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(2);

/// When the writer thread runs its maintenance passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cadence {
    /// A pass at once, then one at this wall-clock interval (native sources, a replay at recorded pace).
    Every(Duration),
    /// A pass at once and none after it (a replay at maximum speed, BC-2890): its clock jumps from one trace tick
    /// to the next as soon as the lanes are idle, while the online classifier's label frames and the writer's queue
    /// still follow, up to hours of trace time behind it. A pass on a wall-clock interval sealed the blocks and ran
    /// the daily job as of that clock, before the frames still queued: a replay that outlasted the interval (under
    /// load) lost the labels of whole days.
    AtStart,
}

/// How a host starts its writer thread ([`spawn_with`]).
pub type Spawn = fn(Writer, Arc<dyn Clock>, Cadence, Retention) -> std::io::Result<WriterHandle>;

/// The history the writer thread keeps (#87): the policy of the stored history size and the grace of a shortening
/// still waiting (RS-1), both from the settings file ([`crate::settings_file`]), so that a restart within the grace
/// keeps it (history-and-recording plan §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Retention {
    pub jobs: JobPolicy,
    pub grace: Option<Grace>,
}

/// Starts the writer thread with the maintenance `cadence` (the host's: [`Cadence::Every`] [`MAINTENANCE_EVERY`], or
/// [`Cadence::AtStart`] for a replay at maximum speed) and the default history (All).
#[cfg(test)]
pub fn spawn(
    writer: Writer,
    clock: Arc<dyn Clock>,
    cadence: Cadence,
) -> std::io::Result<WriterHandle> {
    spawn_with(writer, clock, cadence, Retention::default())
}

/// Starts the writer thread with the maintenance `cadence`, keeping the history of `retention`.
pub fn spawn_with(
    writer: Writer,
    clock: Arc<dyn Clock>,
    cadence: Cadence,
    retention: Retention,
) -> std::io::Result<WriterHandle> {
    let handle = writer_thread::spawn(
        writer,
        ThreadConfig {
            capacity: QUEUE_CAPACITY,
            maintenance_every: match cadence {
                Cadence::Every(every) => Some(every),
                Cadence::AtStart => None,
            },
            jobs: retention.jobs,
            grace: retention.grace,
            ..ThreadConfig::new(clock)
        },
    )?;
    if cadence == Cadence::AtStart {
        // The pass at start of `Cadence::Every`, answered before anything else is queued; as there, its error is
        // kept in the thread's status (`last_error`), and a thread that stopped is found by the host's checks.
        let _ = handle.maintain();
    }
    Ok(handle)
}

/// One status line.
pub fn status_line(status: &WriterStatus, now: Timestamp, uptime_s: u64) -> String {
    let mut line = format!(
        "{} up {} | series {} | frames {} ok, {} rejected | pending {} samples | sealed {} block(s) | daily job {}",
        format::utc(now),
        format::clock(uptime_s),
        status.series,
        status.frames_accepted,
        status.frames_rejected,
        status.pending_samples,
        status.blocks_sealed,
        status
            .daily_done
            .map_or_else(|| "not run yet".to_owned(), format::utc_date),
    );
    if status.disk_full_since.is_some() {
        line.push_str(" | DISK FULL, samples kept in memory");
    }
    if let Some(e) = &status.last_error {
        line.push_str(&format!(" | last error: {e}"));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::identity::{
        EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
    };
    use perfy_model::time::ManualClock;
    use perfy_model::units::{Resolution, Unit};
    use perfy_store::db::{Access, open};
    use perfy_store::writer::StagePolicy;
    use perfy_testkit::TestDir;

    /// How long a test waits for the real writer thread to answer a barrier: far above the service's
    /// [`STATUS_TIMEOUT`], which bounds a stalled thread, so that a loaded PC cannot exceed it.
    const TEST_STATUS_WAIT: Duration = Duration::from_secs(30);

    /// 2026-10-05T01:00:00Z: the daily job of 2026-10-05 is due.
    fn after_midnight() -> Timestamp {
        Timestamp::from_secs(1_791_162_000)
    }

    fn writer(dir: &TestDir) -> (Writer, SeriesId) {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
        crate::analytics::tests::no_flush(&w);
        w.register_group(GroupId(1), "g", 1_000_000).expect("group");
        let id = w
            .register_series(
                &SeriesDesc {
                    key: SeriesKey {
                        metric: MetricName::new("cpu.busy").expect("metric"),
                        entity: EntityKey::cpu_package(0),
                        source: SourceName::new("test").expect("source"),
                    },
                    unit: Unit::Ratio,
                    kind: SeriesKind::Gauge,
                    resolution: Resolution::new(0.001).expect("lsb"),
                    counter_bits: None,
                },
                GroupId(1),
                Timestamp::from_secs(0),
            )
            .expect("series");
        (w, id)
    }

    fn frame(id: SeriesId, s: i64) -> GroupFrame {
        GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(s),
            samples: vec![(
                id,
                Sample {
                    value: Some(0.5),
                    flags: SampleFlags::NONE,
                },
            )],
        }
    }

    /// Item 632 (BC-3809): the refusal of a store that holds planner statistics says that the running service will try to
    /// remove them within about a minute, or an hour after a failed try (`REMOVAL_DELAY_MAX`), which the window shows
    /// whole after its prefixes (73 bytes of the 253 it keeps). The service's and the console host's writer threads run a maintenance pass
    /// every [`MAINTENANCE_EVERY`] (`layout.rs`), each due that long after the previous one started, once the commands
    /// queued meanwhile are handled (review 632-tests-1, perfy-store's
    /// `the_next_timed_pass_is_due_every_after_the_start_of_the_previous_one`), and each pass removes them first
    /// (perfy-store's `a_maintenance_pass_removes_statistics_written_while_the_service_runs`).
    #[test]
    fn the_statistics_refusal_states_the_maintenance_delay() {
        let text = perfy_store::db::DbError::PlannerStatistics("sqlite_stat1").to_string();
        let shown = text.get(..180).unwrap_or_default();
        assert_eq!(
            (
                MAINTENANCE_EVERY <= Duration::from_secs(60),
                perfy_store::writer_thread::REMOVAL_DELAY_MAX <= Duration::from_secs(3600),
                shown.contains(
                    "will try to remove them from its store within about a minute, or an hour after a failed try"
                )
            ),
            (true, true, true),
            "{shown}"
        );
    }

    /// The host's thread runs the maintenance at start: samples of the previous day are sealed and the
    /// daily job runs; the shutdown commits what is pending.
    #[test]
    fn the_host_thread_runs_the_maintenance_at_start() {
        let dir = TestDir::new("store-thread-maintenance");
        let (mut w, id) = writer(&dir);
        let today = after_midnight().micros() / 1_000_000;
        for s in 0..10 {
            assert!(w.accept(&frame(id, today - 7200 + s)).expect("accept"));
        }
        let store = spawn(
            w,
            Arc::new(ManualClock::new(after_midnight())),
            Cadence::Every(MAINTENANCE_EVERY),
        )
        .expect("spawn");
        store.sender().send(frame(id, today)).expect("send");
        let status = store.status(TEST_STATUS_WAIT).expect("status");
        assert_eq!(status.blocks_sealed, 1, "{status:?}");
        assert_eq!(
            status.daily_done.map(format::utc_date).as_deref(),
            Some("2026-10-05")
        );
        assert_eq!(store.shutdown().expect("shutdown").written, 1);
    }

    #[test]
    fn status_lines_show_the_counters() {
        let st = WriterStatus {
            frames_accepted: 60,
            frames_rejected: 1,
            series: 3,
            pending_samples: 12,
            blocks_sealed: 2,
            daily_done: Some(after_midnight()),
            disk_full_since: Some(after_midnight()),
            last_error: Some("x".to_owned()),
            last_stage_commit: None,
            processes: Default::default(),
            repair: None,
            rows_left: None,
            keys_repaired: None,
            statistics_kept: None,
        };
        assert_eq!(
            status_line(&st, after_midnight(), 3661),
            "2026-10-05T01:00:00Z up 01:01:01 | series 3 | frames 60 ok, 1 rejected | pending 12 samples \
             | sealed 2 block(s) | daily job 2026-10-05 | DISK FULL, samples kept in memory | last error: x"
        );
        assert!(
            status_line(&WriterStatus::default(), after_midnight(), 0)
                .ends_with("daily job not run yet")
        );
    }
}
