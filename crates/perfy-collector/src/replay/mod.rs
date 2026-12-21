//! `--source replay:<trace>` and `--record <trace>` ([`record`]).
//!
//! `--source replay:<trace>`: the console host plays a trace file through the production path (the replay
//! providers of `perfy_collect::providers::replay`, the lanes, the assembler, the store and the pipe), docs/dev/
//! testing.md §5.
//!
//! Time: frames keep their recorded UTC ticks, so the lanes and the store's maintenance run on a clock at the
//! replayed time.
//! - `--replay-speed recorded` (default): a [`PacedClock`] whose UTC stands half a second before the first trace
//!   tick until the runtime starts ([`ReplayHost::timebase`]) and then advances with QPC; the system ticker waits on
//!   it, so the trace plays at its own pace (gaps too). Starting it when the trace is opened instead let a slow
//!   start (opening the store, registering the series: seconds under load) pass the first trace tick before the
//!   lanes ran, so the first frames were skipped (BC-87).
//! - `--replay-speed max`: a manual clock and ticker, moved from one trace tick to the next by a driver thread
//!   once the lane is idle (`drive_at_max_speed`): deterministic, no LATE flag, no skipped tick.
//!
//! The store receives the recorded timestamps, so a replay needs a data directory without data at or after the
//! trace's first tick ([`ReplayHost::check_store`]): the writer would refuse those frames as a backward clock
//! step. Use a fresh data directory per replay. Series are registered at the trace's first tick, so the store
//! of a replay at maximum speed does not depend on when it ran. The host stops when the trace is played.

pub mod record;

use crate::cli::{ReplayArgs, ReplaySpeed};
use crate::runtime::Timebase;
use perfy_collect::provider::Provider;
use perfy_collect::providers::replay::{Drive, FeedStats, Replay, drive_at_max_speed};
use perfy_collect::schedule::{ManualTicker, QpcClock, SystemTicker, Ticker};
use perfy_model::frame::GroupId;
use perfy_model::time::{Clock, ManualClock, QpcInstant, Timestamp, qpc_micros_between};
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;

/// The replay clock starts this long before the first trace tick, so that the lanes wait for that tick.
const LEAD_US: i64 = 500_000;

/// A clock whose UTC stands at a chosen time until [`PacedClock::start`], then advances with QPC (recorded pace):
/// wall-clock steps of this machine do not reach it, and it never steps backwards.
#[derive(Debug)]
pub struct PacedClock {
    inner: QpcClock,
    start_utc: Timestamp,
    /// The QPC value at [`PacedClock::start`]; 0 until then.
    start_qpc: AtomicU64,
}

impl PacedClock {
    /// A clock standing at `start_utc`.
    pub fn starting_at(start_utc: Timestamp) -> PacedClock {
        PacedClock {
            inner: QpcClock::new(),
            start_utc,
            start_qpc: AtomicU64::new(0),
        }
    }

    /// Lets the clock advance from now on (the first call counts).
    pub fn start(&self) {
        let now = self.inner.now_qpc().0.max(1);
        let _ = self
            .start_qpc
            .compare_exchange(0, now, Ordering::SeqCst, Ordering::SeqCst);
    }
}

impl Clock for PacedClock {
    fn now_utc(&self) -> Timestamp {
        let start = self.start_qpc.load(Ordering::SeqCst);
        if start == 0 {
            return self.start_utc;
        }
        let elapsed = qpc_micros_between(
            QpcInstant(start),
            self.inner.now_qpc(),
            self.inner.qpc_frequency(),
        );
        self.start_utc
            .checked_add_micros(elapsed)
            .unwrap_or(self.start_utc)
    }

    fn now_qpc(&self) -> QpcInstant {
        self.inner.now_qpc()
    }

    fn qpc_frequency(&self) -> u64 {
        self.inner.qpc_frequency()
    }
}

/// A trace opened for the console host, with its clock.
pub struct ReplayHost {
    replay: Replay,
    speed: ReplaySpeed,
    clock: Arc<dyn Clock>,
    /// The recorded-pace clock (also `clock`), started by [`ReplayHost::timebase`].
    paced: Option<Arc<PacedClock>>,
    ticker: Arc<dyn Ticker>,
    manual: Option<Arc<ManualTicker>>,
    driver: Option<JoinHandle<Drive>>,
    stop: Arc<AtomicBool>,
}

/// Opens the trace of `args` (header and first frame) and builds its providers and clock.
pub fn open(args: &ReplayArgs) -> Result<ReplayHost, String> {
    crate::datadir::local_path(&args.trace).map_err(|e| format!("cannot open the trace: {e}"))?;
    let file =
        std::fs::File::open(&args.trace).map_err(|e| format!("cannot open the trace: {e}"))?;
    let replay =
        Replay::open(BufReader::new(file)).map_err(|e| format!("cannot replay the trace: {e}"))?;
    if let Some(e) = replay.feed.error() {
        return Err(format!("cannot replay the trace: {e}"));
    }
    let start = replay
        .first_tick
        .and_then(|t| t.checked_add_micros(-LEAD_US))
        .unwrap_or_else(crate::format::utc_now);
    let (clock, paced, ticker, manual): (Arc<dyn Clock>, _, Arc<dyn Ticker>, _) = match args.speed {
        ReplaySpeed::Recorded => {
            let paced = Arc::new(PacedClock::starting_at(start));
            let clock: Arc<dyn Clock> = Arc::clone(&paced) as Arc<dyn Clock>;
            let ticker = Arc::new(SystemTicker::new(Arc::clone(&clock)));
            (clock, Some(paced), ticker, None)
        }
        ReplaySpeed::Max => {
            let clock = Arc::new(ManualClock::new(start));
            let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
            (
                clock,
                None,
                Arc::clone(&ticker) as Arc<dyn Ticker>,
                Some(ticker),
            )
        }
    };
    Ok(ReplayHost {
        replay,
        speed: args.speed,
        clock,
        paced,
        ticker,
        manual,
        driver: None,
        stop: Arc::new(AtomicBool::new(false)),
    })
}

impl ReplayHost {
    /// The replay providers (once; later calls return none).
    pub fn take_providers(&mut self) -> Vec<Box<dyn Provider>> {
        std::mem::take(&mut self.replay.providers)
    }

    /// Groups and series of the trace that are not replayed, and the trace's note.
    pub fn remarks(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "replay: trace version {}, {:?}, {:?}, first tick {}, speed {}",
            self.replay.version,
            self.replay.header.origin,
            self.replay.header.note,
            self.replay
                .first_tick
                .map_or_else(|| "none".to_owned(), crate::format::utc),
            match self.speed {
                ReplaySpeed::Recorded => "recorded",
                ReplaySpeed::Max => "max",
            }
        )];
        lines.extend(self.replay.notes.iter().map(|n| format!("replay: {n}")));
        lines
    }

    /// The UTC time of series registration: the first trace tick (the clock's start without frames).
    pub fn registration_time(&self) -> Timestamp {
        self.replay
            .first_tick
            .unwrap_or_else(|| self.clock.now_utc())
    }

    /// The clock of the lanes and of the store's maintenance.
    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Whether the trace is replayed at maximum speed (its clock moves with the lanes, not with the wall clock).
    pub fn at_max_speed(&self) -> bool {
        self.speed == ReplaySpeed::Max
    }

    /// The lanes' clock and ticker, taken right before the runtime starts: this starts the recorded-pace clock,
    /// which stood half a second before the first trace tick while the host was starting.
    pub fn timebase(&self) -> Timebase {
        if let Some(paced) = &self.paced {
            paced.start();
        }
        Timebase::Replay {
            clock: Arc::clone(&self.clock),
            ticker: Arc::clone(&self.ticker),
        }
    }

    /// Refuses a database that holds a sample at or after the first trace tick (`db` may not exist yet).
    pub fn check_store(&self, db: &Path) -> Result<(), String> {
        let Some(first) = self.replay.first_tick else {
            return Ok(());
        };
        if !db.exists() {
            return Ok(());
        }
        let view = perfy_store::view::StoreView::open(db)
            .map_err(|e| format!("cannot read the database before the replay: {e}"))?;
        let latest = view
            .series()
            .map_err(|e| format!("cannot read the series catalogue: {e}"))?
            .iter()
            .filter_map(|s| s.last_ts)
            .max();
        match latest {
            Some(last) if last >= first => Err(format!(
                "the data directory holds data up to {}, at or after the trace start {}; replay into a new data \
                 directory",
                crate::format::utc(last),
                crate::format::utc(first)
            )),
            _ => Ok(()),
        }
    }

    /// Starts the driver thread at maximum speed (`lanes`: the runtime's lane count).
    pub fn start(&mut self, lanes: usize) -> std::io::Result<()> {
        let Some(ticker) = self.manual.clone() else {
            return Ok(());
        };
        let feed = Arc::clone(&self.replay.feed);
        let stop = Arc::clone(&self.stop);
        let handle = std::thread::Builder::new()
            .name("perfy-replay-driver".to_owned())
            .spawn(move || drive_at_max_speed(&feed, &ticker, lanes, &stop))?;
        self.driver = Some(handle);
        Ok(())
    }

    /// The tick of the last frame that the replay played in the collector group `group`, whatever ids the trace
    /// gives its groups ([`Replay::last_played`]), once every frame of the trace was played or dropped (item 332: the
    /// online classifier's input ends with the 1 s group's); `None` before then (a drive that gave up on lanes that
    /// did not finish a tick leaves frames unplayed), and when it played none in the group.
    pub fn last_tick(&self, group: GroupId) -> Option<Timestamp> {
        if self.replay.feed.finished() {
            self.replay.last_played(group)
        } else {
            None
        }
    }

    /// Whether the trace is played (at maximum speed: the driver returned).
    pub fn done(&self) -> bool {
        match (&self.driver, self.speed) {
            (Some(d), _) => d.is_finished(),
            (None, ReplaySpeed::Max) => true,
            (None, ReplaySpeed::Recorded) => self.replay.feed.finished(),
        }
    }

    /// Stops the driver; returns the summary line, or an error when the trace failed or the lanes stalled.
    pub fn finish(mut self) -> Result<String, String> {
        self.stop.store(true, Ordering::SeqCst);
        let drive = self.driver.take().map(JoinHandle::join);
        let FeedStats {
            frames_read,
            frames_replayed,
            frames_skipped,
            sections_replayed,
        } = self.replay.feed.stats();
        let summary = format!(
            "replay: {frames_replayed} of {frames_read} frame(s) read replayed, {frames_skipped} skipped, \
             {sections_replayed} process section(s)"
        );
        if let Some(e) = self.replay.feed.error() {
            return Err(format!("{summary}; the trace is corrupt: {e}"));
        }
        match drive {
            Some(Ok(Drive::NotIdle { at })) => Err(format!(
                "{summary}; the lanes did not finish the tick {} in time",
                crate::format::utc(at)
            )),
            Some(Err(_)) => Err(format!("{summary}; the replay driver panicked")),
            _ => Ok(summary),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BC-87: the recorded-pace clock stands still until the runtime starts, so a slow host start cannot pass the
    /// first trace tick before the lanes run; then it advances with QPC and never steps back.
    #[test]
    fn the_paced_clock_waits_for_the_runtime_start() {
        let t0 = Timestamp::from_secs(1_790_157_600);
        let clock = PacedClock::starting_at(t0);
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert_eq!(clock.now_utc(), t0, "a slow start does not move the clock");
        clock.start();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let moved = clock.now_utc();
        assert!(moved > t0, "{moved:?}");
        clock.start();
        assert!(clock.now_utc() >= moved, "a second start changes nothing");
    }

    /// Item 332: the last second of the 1 s group that the replay played is named only once every frame of the
    /// trace was played or dropped, so that a drive that gave up early leaves the classifier's input to the stop.
    #[test]
    fn the_last_second_played_is_named_once_the_trace_is_played() {
        let dir = perfy_testkit::TestDir::new("replay-last-tick");
        let inputs: Vec<_> = (0..5)
            .map(|t| crate::analytics::tests::second(t, 0))
            .collect();
        let trace = crate::analytics::tests::write_trace(&dir, &inputs);
        let host = open(&ReplayArgs {
            trace,
            speed: ReplaySpeed::Max,
        })
        .expect("the trace opens");
        // `last_tick` takes the collector's group; the feed takes the trace's own id of its single (1 s) group.
        let group = crate::analytics::ANALYSED_GROUP;
        let trace_group = host.replay.header.groups.first().expect("a group").id;
        let play = |t: Timestamp| {
            host.replay
                .feed
                .take(trace_group, t)
                .expect("the trace reads")
                .expect("a frame at the tick")
        };
        let mut named = vec![host.last_tick(group)];
        for input in &inputs[..4] {
            let _ = play(input.t);
        }
        named.push(host.last_tick(group));
        let _ = play(inputs[4].t);
        named.push(host.last_tick(group));
        assert_eq!(
            named,
            [None, None, Some(inputs[4].t)],
            "nothing played, the last frame not played yet, the trace played"
        );
    }
}
