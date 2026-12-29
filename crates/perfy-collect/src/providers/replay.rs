//! The replay source (`--source replay:<trace>`, docs/design/sensors.md §14, docs/dev/testing.md §5): plays a
//! trace through the production path (registration, lanes, assembler, the host's sink) instead of sensors.
//!
//! - [`Replay::open`] reads the trace header and builds one [`Provider`] per trace group whose period is a
//!   collector cadence ([`crate::groups`]), on the fast lane. A provider describes the trace's series of its
//!   group that match the metric catalogue (`perfy_model::metrics::check`); other series and groups are left out
//!   with a note, so a replay registers only series a native provider could have written.
//! - [`ReplayFeed`] reads the trace once, in (tick, group) order, and only as far as the latest tick a lane asked
//!   for: `sample()` takes the frame of its group at the context's tick, writes its values and flags by local
//!   index and its process rows with `FrameWriter::put_processes`. A tick without a frame writes nothing (the
//!   assembler then emits no frame); frames before the tick that the lane skipped are dropped and counted. At most
//!   [`QUEUE_CAP`] frames wait per group, so memory stays bounded whatever the trace holds.
//! - Time: the host chooses the clock. [`drive_at_max_speed`] moves a `ManualTicker` from one trace tick to the
//!   next as soon as the lanes are idle (deterministic: no sleep, no LATE flag, no skipped tick); at recorded pace
//!   the host runs the lanes on a clock whose UTC starts at the trace's first tick.
//!
//! A corrupt record ends the replay: the frames before it are played, then every provider reports
//! `Unavailable` with the reader's error.

use crate::groups::group_for_period;
use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, TickCtx};
use crate::schedule::ManualTicker;
use perfy_model::frame::GroupId;
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::metrics;
use perfy_model::status::ReasonCode;
use perfy_model::time::{Clock, Timestamp};
use perfy_replay::trace::{TraceEntry, TraceError, TraceHeader, TraceReader};
use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Most frames waiting for one group's provider (a provider that stopped sampling cannot make the feed grow).
pub const QUEUE_CAP: usize = 256;
/// How long [`drive_at_max_speed`] waits for the lanes to finish a tick: a hang guard, not a pace. The supervisor takes
/// up to a full lane queue (`RuntimeConfig::lane_queue`, 4 096 messages) and delivers it to the sink before it takes
/// more, so a lane that finds the queue full again waits for that whole delivery within one tick: 9 s with eight replays
/// side by side on one disk, over 10 s beside other builds (item 601, BC-87). 60 s leaves 14 ms for each message.
pub const IDLE_WAIT: Duration = Duration::from_secs(60);
/// How often [`drive_at_max_speed`] checks its stop flag while it waits.
const STOP_POLL: Duration = Duration::from_millis(50);
/// Notes about left-out series, at most (then one line with the count).
const MAX_SERIES_NOTES: usize = 8;

/// Counters of a feed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FeedStats {
    /// Frames read from the trace.
    pub frames_read: u64,
    /// Frames handed to a provider.
    pub frames_replayed: u64,
    /// Frames dropped: of a group that is not replayed, skipped by the lane, or beyond [`QUEUE_CAP`].
    pub frames_skipped: u64,
    /// Process sections handed to a provider.
    pub sections_replayed: u64,
}

struct FeedState {
    reader: TraceReader<Box<dyn Read + Send>>,
    peeked: Option<TraceEntry>,
    /// The reader returned its last frame, or failed.
    end: bool,
    error: Option<String>,
    /// One queue per replayed group.
    queues: BTreeMap<GroupId, VecDeque<TraceEntry>>,
    /// The tick of the last frame handed to each replayed group's provider (one entry per group at most).
    last_taken: BTreeMap<GroupId, Timestamp>,
    stats: FeedStats,
}

impl FeedState {
    fn load(&mut self) {
        if self.peeked.is_some() || self.end {
            return;
        }
        match self.reader.next_entry() {
            Ok(Some(e)) => {
                self.stats.frames_read = self.stats.frames_read.saturating_add(1);
                self.peeked = Some(e);
            }
            Ok(None) => self.end = true,
            Err(e) => {
                self.end = true;
                self.error = Some(e.to_string());
            }
        }
    }

    /// Moves every frame at or before `tick` from the reader to its group's queue.
    fn pull_through(&mut self, tick: Timestamp) {
        loop {
            self.load();
            let Some(entry) = self.peeked.take_if(|e| e.frame.tick <= tick) else {
                return;
            };
            match self.queues.get_mut(&entry.frame.group) {
                Some(queue) => {
                    if queue.len() >= QUEUE_CAP {
                        queue.pop_front();
                        self.stats.frames_skipped = self.stats.frames_skipped.saturating_add(1);
                    }
                    queue.push_back(entry);
                }
                None => self.stats.frames_skipped = self.stats.frames_skipped.saturating_add(1),
            }
        }
    }

    fn next_tick(&mut self) -> Option<Timestamp> {
        self.load();
        let queued = self
            .queues
            .values()
            .filter_map(|q| q.front().map(|e| e.frame.tick))
            .min();
        let next = self.peeked.as_ref().map(|e| e.frame.tick);
        match (queued, next) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

/// The frames of a trace, shared by the providers of its groups.
pub struct ReplayFeed {
    state: Mutex<FeedState>,
}

impl std::fmt::Debug for ReplayFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayFeed")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl ReplayFeed {
    fn lock(&self) -> MutexGuard<'_, FeedState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The frame of `group` at `tick`, with its process rows; `None` if the trace has none. Earlier frames of the
    /// group that were never taken are dropped. After a read error, the error once the frames before it are
    /// played.
    pub fn take(&self, group: GroupId, tick: Timestamp) -> Result<Option<TraceEntry>, String> {
        let mut s = self.lock();
        s.pull_through(tick);
        let FeedState {
            queues,
            last_taken,
            stats,
            error,
            ..
        } = &mut *s;
        if let Some(queue) = queues.get_mut(&group) {
            while queue.front().is_some_and(|e| e.frame.tick < tick) {
                queue.pop_front();
                stats.frames_skipped = stats.frames_skipped.saturating_add(1);
            }
            if let Some(entry) = queue.pop_front_if(|e| e.frame.tick == tick) {
                stats.frames_replayed = stats.frames_replayed.saturating_add(1);
                if entry.processes.is_some() {
                    stats.sections_replayed = stats.sections_replayed.saturating_add(1);
                }
                last_taken.insert(group, entry.frame.tick);
                return Ok(Some(entry));
            }
            if queue.is_empty()
                && let Some(e) = error
            {
                return Err(e.clone());
            }
        }
        Ok(None)
    }

    /// The tick of the next frame not yet taken.
    pub fn next_tick(&self) -> Option<Timestamp> {
        self.lock().next_tick()
    }

    /// Drops every frame at or before `tick` that no provider took (counted as skipped).
    pub fn discard_through(&self, tick: Timestamp) {
        let mut s = self.lock();
        s.pull_through(tick);
        let FeedState { queues, stats, .. } = &mut *s;
        for queue in queues.values_mut() {
            while queue.pop_front_if(|e| e.frame.tick <= tick).is_some() {
                stats.frames_skipped = stats.frames_skipped.saturating_add(1);
            }
        }
    }

    /// The tick of the last frame of the trace group `group` handed to its provider: once the feed is
    /// [`ReplayFeed::finished`], the last frame of the group that the replay plays (`None` when it played none).
    /// `group` is the trace's own id; [`Replay::last_played`] answers for a collector group.
    pub fn last_taken(&self, group: GroupId) -> Option<Timestamp> {
        self.lock().last_taken.get(&group).copied()
    }

    /// Whether every frame was read and taken or dropped (or the trace failed).
    pub fn finished(&self) -> bool {
        let mut s = self.lock();
        s.load();
        s.end && s.peeked.is_none() && s.queues.values().all(VecDeque::is_empty)
    }

    /// The read error that ended the replay, if any.
    pub fn error(&self) -> Option<String> {
        self.lock().error.clone()
    }

    pub fn stats(&self) -> FeedStats {
        self.lock().stats
    }
}

/// One trace group replayed as a provider.
struct ReplayProvider {
    feed: Arc<ReplayFeed>,
    group: GroupId,
    source: String,
    cadence: Cadence,
    descs: Vec<SeriesDesc>,
    /// Trace series id to local index.
    local: BTreeMap<SeriesId, usize>,
}

impl Provider for ReplayProvider {
    fn source(&self) -> &str {
        &self.source
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.descs.clone()
    }

    fn cadence(&self) -> Cadence {
        self.cadence
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let entry =
            self.feed
                .take(self.group, ctx.tick)
                .map_err(|detail| ProviderError::Unavailable {
                    reason: ReasonCode::NotSupported,
                    detail: format!("replay stopped: {detail}"),
                })?;
        let Some(entry) = entry else {
            return Ok(());
        };
        for (id, sample) in &entry.frame.samples {
            let Some(&index) = self.local.get(id) else {
                continue;
            };
            match sample.value {
                Some(v) => out.put_flagged(index, v, sample.flags),
                None => out.invalid(index, sample.flags),
            }
        }
        if let Some(section) = entry.processes {
            out.put_processes(section.data);
        }
        Ok(())
    }
}

/// A trace opened for replay: its providers and what was left out.
pub struct Replay {
    pub header: TraceHeader,
    /// The trace format version of the file.
    pub version: u16,
    pub feed: Arc<ReplayFeed>,
    /// One provider per replayed group, in group id order.
    pub providers: Vec<Box<dyn Provider>>,
    /// Groups and series left out, one line each.
    pub notes: Vec<String>,
    /// The tick of the first frame (`None` for a trace without frames).
    pub first_tick: Option<Timestamp>,
}

impl std::fmt::Debug for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replay")
            .field("note", &self.header.note)
            .field("providers", &self.providers.len())
            .field("notes", &self.notes)
            .field("first_tick", &self.first_tick)
            .finish_non_exhaustive()
    }
}

impl Replay {
    /// Reads the header of the trace in `input` and builds the providers (see the module documentation).
    pub fn open<R: Read + Send + 'static>(input: R) -> Result<Replay, TraceError> {
        let boxed: Box<dyn Read + Send> = Box::new(input);
        let reader = TraceReader::new(boxed)?;
        let header = reader.header().clone();
        let version = reader.version();
        let mut notes = Vec::new();
        let mut series_notes = Vec::new();
        let mut plan = Vec::new();
        for group in &header.groups {
            let period = group.grid.period_micros();
            let Some(spec) = group_for_period(period) else {
                let count = header.series.iter().filter(|s| s.group == group.id).count();
                notes.push(format!(
                    "trace group {} (period {period} us) is not a collector cadence: its {count} series are not \
                     replayed",
                    group.id.0
                ));
                continue;
            };
            let mut descs = Vec::new();
            let mut local = BTreeMap::new();
            for s in header.series.iter().filter(|s| s.group == group.id) {
                match metrics::check(&s.desc) {
                    Ok(_) => {
                        local.insert(s.id, descs.len());
                        descs.push(s.desc.clone());
                    }
                    Err(e) => series_notes.push(format!("series not replayed: {e}")),
                }
            }
            plan.push((group.id, spec, descs, local));
        }
        if series_notes.len() > MAX_SERIES_NOTES {
            let more = series_notes.len() - MAX_SERIES_NOTES;
            series_notes.truncate(MAX_SERIES_NOTES);
            series_notes.push(format!(
                "{more} more series outside the metric catalogue are not replayed"
            ));
        }
        notes.extend(series_notes);
        let queues = plan.iter().map(|(id, ..)| (*id, VecDeque::new())).collect();
        let feed = Arc::new(ReplayFeed {
            state: Mutex::new(FeedState {
                reader,
                peeked: None,
                end: false,
                error: None,
                queues,
                last_taken: BTreeMap::new(),
                stats: FeedStats::default(),
            }),
        });
        let first_tick = feed.next_tick();
        let providers = plan
            .into_iter()
            .map(|(group, spec, descs, local)| {
                Box::new(ReplayProvider {
                    feed: Arc::clone(&feed),
                    group,
                    source: format!("replay-{}", spec.name),
                    cadence: Cadence {
                        period_us: spec.period_us,
                        lane: Lane::Fast,
                    },
                    descs,
                    local,
                }) as Box<dyn Provider>
            })
            .collect();
        Ok(Replay {
            header,
            version,
            feed,
            providers,
            notes,
            first_tick,
        })
    }

    /// The tick of the last frame handed to the providers that play in the collector group `group`
    /// ([`crate::groups`]); `None` when none was handed. A trace numbers its groups as it likes (its ids are local
    /// to it, as its series ids are), and each trace group plays in the collector group of its period
    /// ([`Replay::open`]): this is the latest [`ReplayFeed::last_taken`] over the trace groups of that period (item
    /// 332: the trace's last second of the 1 s group, whatever its trace id, and with two 1 s groups the later end).
    pub fn last_played(&self, group: GroupId) -> Option<Timestamp> {
        self.header
            .groups
            .iter()
            .filter(|g| group_for_period(g.grid.period_micros()).is_some_and(|s| s.id == group))
            .filter_map(|g| self.feed.last_taken(g.id))
            .max()
    }
}

/// How [`drive_at_max_speed`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drive {
    /// Every frame of the trace was played.
    Finished,
    /// `stop` was set.
    Stopped,
    /// The lanes did not finish a tick within [`IDLE_WAIT`].
    NotIdle { at: Timestamp },
}

/// Plays the feed as fast as the runtime takes it: waits until `lanes` lanes are idle, drops what they did not
/// take, then moves the ticker's clock to the next trace tick; returns once the trace is played or `stop` is set.
/// The clock must start before the first trace tick (the lanes then wait for it).
pub fn drive_at_max_speed(
    feed: &ReplayFeed,
    ticker: &ManualTicker,
    lanes: usize,
    stop: &AtomicBool,
) -> Drive {
    loop {
        let now = ticker.clock().now_utc();
        // Short waits, so that a stop request is seen within one of them.
        let started = std::time::Instant::now();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Drive::Stopped;
            }
            if ticker.wait_for_idle(lanes, STOP_POLL) {
                break;
            }
            if started.elapsed() >= IDLE_WAIT {
                return Drive::NotIdle { at: now };
            }
        }
        feed.discard_through(now);
        match feed.next_tick() {
            Some(next) => ticker.advance_micros(next.micros_since(now)),
            None => return Drive::Finished,
        }
    }
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;
