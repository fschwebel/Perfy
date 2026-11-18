//! The frame assembler (docs/design/sensors.md section 14): joins the reports of every provider of a sample
//! group for one tick into one [`GroupFrame`], with its series ordered by id.
//!
//! - A frame closes as soon as every live provider of its group has reported this tick or a later one (a
//!   provider that skipped the tick never will), or one group period after the tick at the latest. Reports for
//!   a tick whose frame is closed are dropped and counted, so frames of a group are emitted once per tick with
//!   strictly increasing ticks (as the writer requires; after a backward clock step, ticks are dropped until
//!   they pass the last emitted one).
//! - LATE: the values of a call that ended more than the grace (300 ms) after the scheduled tick, or that
//!   started reading more than 250 ms after it (design review A4: the values describe another instant).
//! - STALE: when a frame closes without a live provider that has been silent for at least twice its cadence,
//!   its series get an invalid sample flagged STALE; a provider missing a single tick just leaves its series
//!   out (the store records an invalid sample).
//! - Absent (the component behind the provider is down, M4b) gives the same samples and an Unavailable status
//!   with its reason, while the provider stays live and is called again next tick.
//! - Transient errors give invalid samples flagged SOURCE_ERROR and a Degraded status; out-of-range and duplicate
//!   local indexes are dropped (first wins). A provider that works in part (`FrameWriter::degraded`) keeps its values
//!   and gets a Degraded status with its reason (security review of item 309, M2).
//! - Plausibility (DEC-125): every value a provider writes passes the shared check of its metric's physical range
//!   ([`perfy_model::metrics::plausibility`]): a finite value outside the range is kept and flagged IMPLAUSIBLE,
//!   a NaN or an infinity becomes an invalid sample flagged IMPLAUSIBLE. A failed read stays SOURCE_ERROR.
//! - Unavailable (returned, panicked or hung) removes the provider from its group; its series are no longer
//!   written.
//! - Status changes (of kind, or of an Unavailable status) and calls over the soft budget are reported as notes, at
//!   most once a minute per provider; a note counts the changes left out before it, and after changes left out the
//!   status that holds is noted once the minute has passed, so that the log ends on it (item 292 review I4: changes
//!   to and from Unavailable were noted at every report). A provider that leaves its group is noted at once.
//! - Process rows (sensors.md §4.2): the rows a provider wrote for a tick travel with its report and become the
//!   [`ProcessSection`] of the frame of that tick, taken with [`Assembler::take_processes`] when the frame is
//!   delivered. At most `MAX_ROWS` rows per tick (rows beyond are folded into the "other" bucket, repeated
//!   instances dropped, both counted); one provider per group and tick (a second section is dropped and
//!   counted); a section whose frame is not emitted is dropped and counted.

use crate::groups::GroupSpec;
use crate::provider::{Cadence, Lane};
use crate::register::Registration;
use perfy_model::frame::{FrameBuilder, GroupFrame, GroupId, SampleFlags, SampleGroup};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::metrics::{Plausible, plausibility, plausible_range};
use perfy_model::process::{Activity, ProcessSection, ProcessTick};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

/// Grace after the scheduled tick before values are flagged LATE.
pub const GRACE_US: i64 = 300_000;
/// A read that starts more than this after the scheduled tick is flagged LATE (design review A4).
pub const OFF_TICK_US: i64 = 250_000;
/// Minimum interval between two rate-limited notes of one provider.
const NOTE_INTERVAL_US: i64 = 60_000_000;

/// What one `sample()` call produced.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The entries of the provider's `FrameWriter`: local index, value, flags.
    Values(Vec<(usize, Option<f64>, SampleFlags)>),
    /// The entries, as `Values`, of a source that works in part (`FrameWriter::degraded`): the values are kept and
    /// the source is reported Degraded with `reason` (security review of item 309, M2).
    Degraded {
        entries: Vec<(usize, Option<f64>, SampleFlags)>,
        reason: ReasonCode,
        detail: String,
    },
    Transient(String),
    /// Returned `Absent`: like `Transient`, with the source reported Unavailable for `reason`; the provider
    /// stays live.
    Absent {
        reason: ReasonCode,
        detail: String,
    },
    /// Returned `Unavailable`, panicked (`Panicked`) or hung (`Hung`).
    Unavailable {
        reason: ReasonCode,
        detail: String,
    },
}

/// One provider call, sent by a lane to the assembler.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Provider index (registration order).
    pub provider: usize,
    pub tick: Timestamp,
    /// Microseconds from the scheduled tick to the start of the call (the read's offset from the tick).
    pub start_us: i64,
    /// Microseconds from the scheduled tick to the end of the call.
    pub late_us: i64,
    /// Duration of the call in microseconds (monotonic clock).
    pub duration_us: i64,
    pub outcome: Outcome,
    /// The process rows the call wrote (`FrameWriter::put_processes`); used with `Outcome::Values` only.
    pub processes: Option<ProcessTick>,
}

/// Status and counters of one provider, for display.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderStatus {
    pub source: String,
    pub lane: Lane,
    pub period_us: i64,
    pub group: Option<GroupId>,
    pub status: SourceStatus,
    /// Number of series mapped to the store.
    pub series: usize,
    /// Last tick the provider reported.
    pub last_tick: Option<Timestamp>,
    /// Calls that returned values.
    pub ok_calls: u64,
    pub transient_errors: u64,
    /// Calls whose values were flagged LATE.
    pub late_calls: u64,
    /// Frames in which its series were flagged STALE.
    pub stale_frames: u64,
    /// Calls over the lane's soft budget.
    pub over_budget: u64,
    pub last_duration_us: i64,
    pub max_duration_us: i64,
    /// Entries with an unknown local index.
    pub invalid_entries: u64,
}

/// Counters of the assembler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AssemblerStats {
    pub frames: u64,
    /// Reports that arrived after their frame was closed.
    pub dropped_reports: u64,
    /// Frames not emitted: tick not after the group's last emitted tick, or off the group's grid.
    pub refused_frames: u64,
    /// Process sections handed out with their frames.
    pub process_sections: u64,
    /// Process rows removed by the bounds (beyond `MAX_ROWS`, folded into "other"; or a repeated instance).
    pub truncated_process_rows: u64,
    /// Process sections dropped: a second one for the same group and tick, a report after its frame closed,
    /// or a frame that was not emitted.
    pub dropped_process_sections: u64,
}

#[derive(Debug)]
struct Prov {
    status: ProviderStatus,
    series: Vec<Option<SeriesId>>,
    /// The plausible range of each local index's metric (DEC-125).
    ranges: Vec<Option<Plausible>>,
    live: bool,
    budget_us: i64,
    last_heard: Option<Timestamp>,
    last_note: Option<Timestamp>,
    suppressed: u64,
    over_budget_noted: u64,
}

#[derive(Debug, Default)]
struct Pending {
    reported: BTreeSet<usize>,
    samples: Vec<(SeriesId, Option<f64>, SampleFlags)>,
    processes: Option<ProcessTick>,
}

#[derive(Debug)]
struct Group {
    spec: SampleGroup,
    members: Vec<usize>,
    pending: BTreeMap<Timestamp, Pending>,
    last_emitted: Option<Timestamp>,
    first_tick: Option<Timestamp>,
}

/// Soft budgets of the lanes, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    pub fast_us: i64,
    pub slow_us: i64,
}

impl Budgets {
    /// Soft budget of a provider: the fast budget on the fast lane; on a slow lane the slow budget, but at most
    /// the provider's period (a 1 s provider on its own lane, such as EMI, is over budget when it misses a tick)
    /// and never below the fast budget.
    pub fn for_cadence(&self, cadence: Cadence) -> i64 {
        match cadence.lane {
            Lane::Fast => self.fast_us,
            Lane::Slow => self.slow_us.min(cadence.period_us.max(self.fast_us)),
        }
    }
}

impl Default for Budgets {
    fn default() -> Budgets {
        Budgets {
            fast_us: 20_000,
            slow_us: 30_000_000,
        }
    }
}

/// Joins provider reports into group frames. Pure: time comes in as arguments.
#[derive(Debug)]
pub struct Assembler {
    providers: Vec<Prov>,
    groups: BTreeMap<GroupId, Group>,
    grace_us: i64,
    off_tick_us: i64,
    stats: AssemblerStats,
    notes: Vec<String>,
    /// Process sections of emitted frames, until the runtime delivers the frame.
    ready: Vec<ProcessSection>,
}

impl Assembler {
    /// `grace_us` and `off_tick_us` are the LATE limits for the end of the call and the start of the read.
    pub fn new(
        registration: &Registration,
        grace_us: i64,
        off_tick_us: i64,
        budgets: Budgets,
    ) -> Assembler {
        let mut groups: BTreeMap<GroupId, Group> = BTreeMap::new();
        let mut providers = Vec::with_capacity(registration.providers().len());
        for (i, p) in registration.providers().iter().enumerate() {
            let live = p.schedulable();
            if let (true, Some(g)) = (live, p.group) {
                groups
                    .entry(g.id)
                    .or_insert_with(|| new_group(g))
                    .members
                    .push(i);
            }
            providers.push(Prov {
                status: ProviderStatus {
                    source: p.source.clone(),
                    lane: p.cadence.lane,
                    period_us: p.cadence.period_us,
                    group: p.group.map(|g| g.id),
                    status: p.status.clone(),
                    series: p.series.iter().flatten().count(),
                    last_tick: None,
                    ok_calls: 0,
                    transient_errors: 0,
                    late_calls: 0,
                    stale_frames: 0,
                    over_budget: 0,
                    last_duration_us: 0,
                    max_duration_us: 0,
                    invalid_entries: 0,
                },
                series: p.series.clone(),
                ranges: ranges_of(&p.descs),
                live,
                budget_us: budgets.for_cadence(p.cadence),
                last_heard: None,
                last_note: None,
                suppressed: 0,
                over_budget_noted: 0,
            });
        }
        Assembler {
            providers,
            groups,
            grace_us,
            off_tick_us,
            stats: AssemblerStats::default(),
            notes: Vec::new(),
            ready: Vec::new(),
        }
    }

    /// The process section of the emitted frame of `group` at `tick`, if a provider wrote rows for it. The
    /// runtime takes it when it delivers the frame.
    pub fn take_processes(&mut self, group: GroupId, tick: Timestamp) -> Option<ProcessSection> {
        let i = self
            .ready
            .iter()
            .position(|s| s.group == group && s.tick == tick)?;
        Some(self.ready.swap_remove(i))
    }

    pub fn statuses(&self) -> Vec<ProviderStatus> {
        self.providers.iter().map(|p| p.status.clone()).collect()
    }

    pub fn stats(&self) -> AssemblerStats {
        self.stats
    }

    /// Notes for the log since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// Whether provider `index` is still scheduled.
    pub fn is_live(&self, index: usize) -> bool {
        self.providers.get(index).is_some_and(|p| p.live)
    }

    /// The sample group of provider `index`.
    pub fn group_of(&self, index: usize) -> Option<GroupId> {
        self.providers.get(index)?.status.group
    }

    /// The store series of provider `index`, by local index.
    pub fn series_of(&self, index: usize) -> &[Option<SeriesId>] {
        self.providers.get(index).map_or(&[], |p| &p.series)
    }

    /// The provider whose series `id` is.
    pub fn owner_of(&self, id: SeriesId) -> Option<usize> {
        self.providers
            .iter()
            .position(|p| p.series.contains(&Some(id)))
    }

    /// Replaces the series map of provider `index` after a new `describe()` (`descs`, in local index order):
    /// reports from now on use the new local indexes; samples already pending keep their series.
    pub fn remap(&mut self, index: usize, series: Vec<Option<SeriesId>>, descs: &[SeriesDesc]) {
        if let Some(p) = self.providers.get_mut(index) {
            p.status.series = series.iter().flatten().count();
            p.series = series;
            p.ranges = ranges_of(descs);
        }
    }

    /// Applies one report; returns the frames it completes, in tick order.
    pub fn on_report(&mut self, report: Report) -> Vec<GroupFrame> {
        let Some(p) = self.providers.get_mut(report.provider) else {
            return Vec::new();
        };
        let Some(group_id) = p.status.group.filter(|_| p.live) else {
            return Vec::new();
        };
        let tick = report.tick;
        p.status.last_duration_us = report.duration_us;
        p.status.max_duration_us = p.status.max_duration_us.max(report.duration_us);
        if report.duration_us > p.budget_us {
            p.status.over_budget += 1;
            if note_due(&mut p.last_note, tick) {
                let n = p.status.over_budget - p.over_budget_noted;
                p.over_budget_noted = p.status.over_budget;
                self.notes.push(format!(
                    "{}: {n} call(s) over the {} us budget, last {} us",
                    p.status.source, p.budget_us, report.duration_us
                ));
            }
        }
        let late = report.late_us > self.grace_us || report.start_us > self.off_tick_us;
        let mut samples = Vec::new();
        let mut processes = None;
        let degraded = match &report.outcome {
            Outcome::Degraded { reason, detail, .. } => Some((*reason, detail.clone())),
            _ => None,
        };
        let new_status = match report.outcome {
            Outcome::Values(entries) | Outcome::Degraded { entries, .. } => {
                if let Some(mut rows) = report.processes {
                    self.stats.truncated_process_rows += rows.bound() as u64;
                    processes = Some(rows);
                }
                p.status.ok_calls += 1;
                if late {
                    p.status.late_calls += 1;
                }
                let mut seen = BTreeSet::new();
                for (index, value, mut flags) in entries {
                    let Some(mapped) = p.series.get(index) else {
                        p.status.invalid_entries += 1;
                        continue;
                    };
                    let (Some(id), true) = (*mapped, seen.insert(index)) else {
                        continue;
                    };
                    let value = match value {
                        Some(v) => {
                            let range = p.ranges.get(index).copied().flatten();
                            let (v, f) = plausibility(range, v);
                            flags = flags.with(f);
                            v
                        }
                        None => None,
                    };
                    if late {
                        flags = flags.with(SampleFlags::LATE);
                    }
                    samples.push((id, value, flags));
                }
                match degraded {
                    Some((reason, detail)) => SourceStatus::Degraded { reason, detail },
                    None => SourceStatus::Ok,
                }
            }
            Outcome::Transient(detail) => {
                p.status.transient_errors += 1;
                let mut flags = SampleFlags::SOURCE_ERROR;
                if late {
                    flags = flags.with(SampleFlags::LATE);
                }
                samples.extend(p.series.iter().flatten().map(|id| (*id, None, flags)));
                SourceStatus::Degraded {
                    reason: ReasonCode::Transient,
                    detail,
                }
            }
            Outcome::Absent { reason, detail } => {
                let mut flags = SampleFlags::SOURCE_ERROR;
                if late {
                    flags = flags.with(SampleFlags::LATE);
                }
                samples.extend(p.series.iter().flatten().map(|id| (*id, None, flags)));
                SourceStatus::Unavailable { reason, detail }
            }
            Outcome::Unavailable { reason, detail } => {
                return self.mark_unavailable(report.provider, reason, detail, tick);
            }
        };
        self.set_status(report.provider, new_status, tick, false);
        let p = &mut self.providers[report.provider];
        p.last_heard = Some(p.last_heard.map_or(tick, |h| h.max(tick)));
        p.status.last_tick = p.last_heard;
        let Some(group) = self.groups.get_mut(&group_id) else {
            return Vec::new();
        };
        if group.last_emitted.is_some_and(|l| tick <= l) {
            self.stats.dropped_reports += 1;
            if processes.is_some() {
                self.stats.dropped_process_sections += 1;
            }
        } else {
            group.first_tick.get_or_insert(tick);
            let pending = group.pending.entry(tick).or_default();
            pending.reported.insert(report.provider);
            pending.samples.extend(samples);
            if let Some(rows) = processes {
                if pending.processes.is_some() {
                    self.stats.dropped_process_sections += 1;
                } else {
                    pending.processes = Some(rows);
                }
            }
        }
        self.close_ready(group_id, None)
    }

    /// Marks a provider Unavailable (it returned Unavailable, panicked or hung) and stops expecting it;
    /// returns the frames that no longer wait for it.
    pub fn mark_unavailable(
        &mut self,
        index: usize,
        reason: ReasonCode,
        detail: String,
        at: Timestamp,
    ) -> Vec<GroupFrame> {
        let Some(p) = self.providers.get_mut(index) else {
            return Vec::new();
        };
        if !p.live {
            return Vec::new();
        }
        p.live = false;
        let group_id = p.status.group;
        self.set_status(
            index,
            SourceStatus::Unavailable { reason, detail },
            at,
            true,
        );
        let Some(group_id) = group_id else {
            return Vec::new();
        };
        if let Some(g) = self.groups.get_mut(&group_id) {
            g.members.retain(|m| *m != index);
        }
        self.close_ready(group_id, None)
    }

    /// Makes a provider marked Unavailable live again (its hung call returned, R28-F03): its group expects it
    /// again; its status stays until its next report.
    pub fn revive(&mut self, index: usize) {
        let Some(p) = self.providers.get_mut(index) else {
            return;
        };
        if p.live {
            return;
        }
        p.live = true;
        if let Some(g) = p.status.group.and_then(|g| self.groups.get_mut(&g))
            && !g.members.contains(&index)
        {
            g.members.push(index);
        }
    }

    /// Closes the frames whose deadline (one period after the tick) has passed.
    pub fn on_time(&mut self, now: Timestamp) -> Vec<GroupFrame> {
        let ids: Vec<GroupId> = self.groups.keys().copied().collect();
        ids.into_iter()
            .flat_map(|g| self.close_ready(g, Some(now)))
            .collect()
    }

    /// When [`Assembler::on_time`] next has a frame to close: one period after the oldest pending tick of a
    /// group. `None` while no frame is pending (the runtime's supervisor sleeps until this time, item 255).
    pub fn next_deadline(&self) -> Option<Timestamp> {
        self.groups
            .values()
            .filter_map(|group| {
                let tick = group.pending.keys().next()?;
                tick.checked_add_micros(group.spec.grid.period_micros())
            })
            .min()
    }

    /// Closes every pending frame (shutdown).
    pub fn flush(&mut self) -> Vec<GroupFrame> {
        self.on_time(Timestamp::from_micros(i64::MAX))
    }

    /// Records the status of provider `index` and notes its changes: a change of kind, or of an Unavailable status, at
    /// most once per [`NOTE_INTERVAL_US`], each note counting the changes left out before it; after changes left out,
    /// the status that holds is noted at its first report once the interval has passed, so that the log ends on it
    /// (item 292 review I4: a component absent and present in turn, or the broker's count of contended samples in an
    /// Unavailable detail, gave a note at every report). `leaving`: the provider leaves its group (it returned
    /// Unavailable, panicked or hung) and sends no later report, so its change is noted at once.
    fn set_status(&mut self, index: usize, status: SourceStatus, at: Timestamp, leaving: bool) {
        let Some(p) = self.providers.get_mut(index) else {
            return;
        };
        if p.status.status == status {
            if p.suppressed > 0 && note_due(&mut p.last_note, at) {
                self.notes.push(format!(
                    "{}: {status} ({} change(s) not logged)",
                    p.status.source, p.suppressed
                ));
                p.suppressed = 0;
            }
            return;
        }
        let kind_changed =
            std::mem::discriminant(&p.status.status) != std::mem::discriminant(&status);
        let unavailable = matches!(status, SourceStatus::Unavailable { .. })
            || matches!(p.status.status, SourceStatus::Unavailable { .. });
        if kind_changed || unavailable {
            let due = if leaving {
                p.last_note = Some(at);
                true
            } else {
                note_due(&mut p.last_note, at)
            };
            if due {
                let extra = if p.suppressed > 0 {
                    format!(" ({} change(s) not logged)", p.suppressed)
                } else {
                    String::new()
                };
                self.notes
                    .push(format!("{}: {status}{extra}", p.status.source));
                p.suppressed = 0;
            } else {
                p.suppressed = p.suppressed.saturating_add(1);
            }
        }
        p.status.status = status;
    }

    fn close_ready(&mut self, group_id: GroupId, now: Option<Timestamp>) -> Vec<GroupFrame> {
        let mut frames = Vec::new();
        while let Some(group) = self.groups.get(&group_id) {
            let Some(&tick) = group.pending.keys().next() else {
                break;
            };
            let period = group.spec.grid.period_micros();
            let all_heard = group
                .members
                .iter()
                .all(|m| self.providers[*m].last_heard.is_some_and(|h| h >= tick));
            let overdue = now.is_some_and(|n| n.micros_since(tick) >= period);
            if !(all_heard || overdue) {
                break;
            }
            if let Some(frame) = self.close(group_id, tick) {
                frames.push(frame);
            }
        }
        frames
    }

    fn close(&mut self, group_id: GroupId, tick: Timestamp) -> Option<GroupFrame> {
        let group = self.groups.get_mut(&group_id)?;
        let mut pending = group.pending.remove(&tick)?;
        let period = group.spec.grid.period_micros();
        let first = group.first_tick.unwrap_or(tick);
        for &m in &group.members {
            if pending.reported.contains(&m) {
                continue;
            }
            let p = &mut self.providers[m];
            let since = p.last_heard.unwrap_or(Timestamp::from_micros(
                first.micros().saturating_sub(period),
            ));
            if tick.micros_since(since) >= period.saturating_mul(2) {
                p.status.stale_frames += 1;
                pending.samples.extend(
                    p.series
                        .iter()
                        .flatten()
                        .map(|id| (*id, None, SampleFlags::STALE)),
                );
            }
        }
        // A section is counted as dropped unless its frame is emitted below.
        let processes = pending.processes.take();
        let dropped = u64::from(processes.is_some());
        if group.last_emitted.is_some_and(|l| tick <= l) {
            self.stats.refused_frames += 1;
            self.stats.dropped_process_sections += dropped;
            return None;
        }
        let Ok(mut builder) = FrameBuilder::new(group.spec, tick) else {
            self.stats.refused_frames += 1;
            self.stats.dropped_process_sections += dropped;
            return None;
        };
        group.last_emitted = Some(tick);
        for (id, value, flags) in pending.samples {
            // Registration gives every series one owner and values are finite here, so push cannot fail.
            let _ = builder.push(id, value, flags);
        }
        let frame = builder.finish();
        if frame.samples.is_empty() {
            self.stats.dropped_process_sections += dropped;
            return None;
        }
        self.stats.frames += 1;
        if let Some(data) = processes {
            self.stats.process_sections += 1;
            self.ready.push(ProcessSection {
                group: group_id,
                tick,
                activity: Activity::Unknown,
                data,
            });
        }
        Some(frame)
    }
}

/// The plausible range of each description's metric, in local index order.
fn ranges_of(descs: &[SeriesDesc]) -> Vec<Option<Plausible>> {
    descs
        .iter()
        .map(|d| plausible_range(d.key.metric.as_str()))
        .collect()
}

fn new_group(spec: GroupSpec) -> Group {
    Group {
        spec: spec.sample_group(),
        members: Vec::new(),
        pending: BTreeMap::new(),
        last_emitted: None,
        first_tick: None,
    }
}

fn note_due(last: &mut Option<Timestamp>, at: Timestamp) -> bool {
    let due = last.is_none_or(|l| at.micros_since(l) >= NOTE_INTERVAL_US || at < l);
    if due {
        *last = Some(at);
    }
    due
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
    use crate::register::register;
    use crate::register::tests::{MemRegistrar, desc};
    use perfy_model::frame::Sample;
    use perfy_model::identity::SeriesDesc;

    const S: i64 = 1_000_000;
    const T0: i64 = 1_790_157_600 * S;

    fn at(us: i64) -> Timestamp {
        Timestamp::from_micros(T0 + us)
    }

    struct Fake {
        source: &'static str,
        cadence: Cadence,
        metrics: usize,
    }

    impl Provider for Fake {
        fn source(&self) -> &str {
            self.source
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            (0..self.metrics)
                .map(|i| desc(&format!("m.{}{i}", self.source), "fake"))
                .collect()
        }
        fn cadence(&self) -> Cadence {
            self.cadence
        }
        fn sample(&mut self, _: &TickCtx, _: &mut FrameWriter) -> Result<(), ProviderError> {
            Ok(())
        }
    }

    fn fake(source: &'static str, period_s: i64, metrics: usize) -> Box<dyn Provider> {
        Box::new(Fake {
            source,
            cadence: Cadence {
                period_us: period_s * S,
                lane: if period_s == 1 {
                    Lane::Fast
                } else {
                    Lane::Slow
                },
            },
            metrics,
        })
    }

    /// Providers a (2 series: ids 1, 2) and b (1 series: id 3) at 1 s; c (1 series: id 4) at 30 s.
    fn assembler() -> Assembler {
        let r = register(
            vec![fake("a", 1, 2), fake("b", 1, 1), fake("c", 30, 1)],
            &mut MemRegistrar::default(),
        )
        .expect("register");
        Assembler::new(&r, GRACE_US, OFF_TICK_US, Budgets::default())
    }

    fn values(provider: usize, tick: i64, entries: &[(usize, f64)]) -> Report {
        Report {
            provider,
            tick: at(tick),
            start_us: 1_000,
            late_us: 5_000,
            duration_us: 1_000,
            outcome: Outcome::Values(
                entries
                    .iter()
                    .map(|&(i, v)| (i, Some(v), SampleFlags::NONE))
                    .collect(),
            ),
            processes: None,
        }
    }

    fn sample(value: Option<f64>, flags: SampleFlags) -> Sample {
        Sample { value, flags }
    }

    #[test]
    fn a_frame_closes_when_every_provider_of_the_group_reported_with_series_ordered_by_id() {
        let mut a = assembler();
        assert!(a.on_report(values(1, S, &[(0, 7.0)])).is_empty());
        let frames = a.on_report(values(0, S, &[(1, 2.0), (0, 1.0)]));
        assert_eq!(
            frames,
            [GroupFrame {
                group: GroupId(1),
                tick: at(S),
                samples: vec![
                    (SeriesId(1), sample(Some(1.0), SampleFlags::NONE)),
                    (SeriesId(2), sample(Some(2.0), SampleFlags::NONE)),
                    (SeriesId(3), sample(Some(7.0), SampleFlags::NONE)),
                ],
            }]
        );
        assert_eq!(a.stats().frames, 1);
    }

    #[test]
    fn values_after_the_grace_are_flagged_late() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let mut r = values(0, S, &[(0, 1.0)]);
        r.late_us = 300_001;
        let frames = a.on_report(r);
        assert_eq!(frames[0].samples[0].1, sample(Some(1.0), SampleFlags::LATE));
        assert_eq!(frames[0].samples[1].1.flags, SampleFlags::NONE);
        assert_eq!(a.statuses()[0].late_calls, 1);
    }

    #[test]
    fn a_read_started_more_than_250_ms_off_tick_is_late_even_if_it_ends_within_the_grace() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let mut r = values(0, S, &[(0, 1.0)]);
        (r.start_us, r.late_us) = (250_001, 260_000);
        let frames = a.on_report(r);
        assert_eq!(frames[0].samples[0].1.flags, SampleFlags::LATE);
        a.on_report(values(1, 2 * S, &[(0, 7.0)]));
        let mut r = values(0, 2 * S, &[(0, 1.0)]);
        (r.start_us, r.late_us) = (250_000, 260_000);
        let frames = a.on_report(r);
        assert_eq!(
            frames[0].samples[0].1.flags,
            SampleFlags::NONE,
            "at the limit"
        );
        assert_eq!(a.statuses()[0].late_calls, 1);
    }

    #[test]
    fn no_frame_pending_gives_no_deadline() {
        let mut a = assembler();
        assert_eq!(a.next_deadline(), None);
        // Both members of the 1 s group report: the frame closes with the second report.
        a.on_report(values(0, S, &[(0, 1.0)]));
        a.on_report(values(1, S, &[(0, 7.0)]));
        assert_eq!(a.next_deadline(), None, "nothing left to close");
    }

    #[test]
    fn a_pending_frame_is_due_one_period_after_its_tick() {
        let mut a = assembler();
        a.on_report(values(0, S, &[(0, 1.0)]));
        let deadline = a.next_deadline().expect("the frame waits for b");
        assert_eq!(deadline, at(2 * S));
        assert!(
            a.on_time(at(2 * S - 1)).is_empty(),
            "not before its deadline"
        );
        assert_eq!(a.on_time(deadline).len(), 1, "closed at its deadline");
    }

    #[test]
    fn the_deadline_is_that_of_the_oldest_pending_frame() {
        let mut a = assembler();
        // Two frames of the 1 s group wait for b; the 30 s group's only member reported, so it waits for none.
        a.on_report(values(0, 30 * S, &[(0, 1.0)]));
        a.on_report(values(0, 31 * S, &[(0, 1.0)]));
        a.on_report(values(2, 30 * S, &[(0, 4.0)]));
        assert_eq!(a.next_deadline(), Some(at(31 * S)));
    }

    #[test]
    fn a_missing_provider_is_left_out_once_then_flagged_stale_after_two_cadences() {
        let mut a = assembler();
        let frames = |a: &mut Assembler, t: i64| {
            let mut f = a.on_report(values(0, t, &[(0, 1.0), (1, 2.0)]));
            f.extend(a.on_time(at(t + S)));
            f
        };
        a.on_report(values(1, S, &[(0, 7.0)]));
        assert_eq!(frames(&mut a, S)[0].samples.len(), 3);
        // b is silent from tick 2 s on.
        let f2 = frames(&mut a, 2 * S);
        assert_eq!(f2.len(), 1, "closed at its deadline");
        assert_eq!(f2[0].samples.len(), 2, "b left out after one silent tick");
        let f3 = frames(&mut a, 3 * S);
        assert_eq!(
            f3[0].samples[2],
            (SeriesId(3), sample(None, SampleFlags::STALE))
        );
        assert_eq!(a.statuses()[1].stale_frames, 1);
    }

    #[test]
    fn a_provider_that_reports_a_later_tick_releases_the_earlier_frame() {
        let mut a = assembler();
        a.on_report(values(0, S, &[(0, 1.0)]));
        // b skipped tick 1 s (its lane was late) and reports 2 s.
        let frames = a.on_report(values(1, 2 * S, &[(0, 7.0)]));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].tick, at(S));
        assert_eq!(frames[0].samples.len(), 1);
    }

    #[test]
    fn frames_of_a_group_are_emitted_once_in_tick_order_and_late_reports_are_dropped() {
        let mut a = assembler();
        a.on_report(values(0, S, &[(0, 1.0)]));
        a.on_report(values(0, 2 * S, &[(0, 2.0)]));
        let frames = a.on_time(at(3 * S));
        let ticks: Vec<Timestamp> = frames.iter().map(|f| f.tick).collect();
        assert_eq!(ticks, [at(S), at(2 * S)]);
        assert!(a.on_report(values(1, S, &[(0, 7.0)])).is_empty());
        assert_eq!(a.stats().dropped_reports, 1);
        // A backward clock step: ticks before the last emitted one are dropped.
        assert!(a.on_report(values(0, -5 * S, &[(0, 1.0)])).is_empty());
        assert_eq!(a.stats().dropped_reports, 2);
    }

    /// Security review of item 309 (M2): a provider that works in part keeps its values and its source is Degraded
    /// with the provider's reason and detail, Ok again at its next plain report.
    #[test]
    fn a_degraded_report_keeps_its_values_and_reports_its_reason() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let frames = a.on_report(Report {
            outcome: Outcome::Degraded {
                entries: vec![(0, Some(1.0), SampleFlags::NONE)],
                reason: ReasonCode::NotSupported,
                detail: "the driver does not advance its timestamp".into(),
            },
            ..values(0, S, &[])
        });
        assert_eq!(frames[0].samples[0].1, sample(Some(1.0), SampleFlags::NONE));
        assert_eq!(
            a.statuses()[0].status,
            SourceStatus::Degraded {
                reason: ReasonCode::NotSupported,
                detail: "the driver does not advance its timestamp".into()
            }
        );
        assert_eq!(a.statuses()[0].ok_calls, 1);
        a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        assert!(a.statuses()[0].status.is_ok());
    }

    #[test]
    fn transient_errors_give_source_error_samples_and_a_degraded_status_until_the_next_success() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let frames = a.on_report(Report {
            outcome: Outcome::Transient("busy".into()),
            ..values(0, S, &[])
        });
        let flags: Vec<SampleFlags> = frames[0].samples.iter().map(|s| s.1.flags).collect();
        assert_eq!(
            flags,
            [
                SampleFlags::SOURCE_ERROR,
                SampleFlags::SOURCE_ERROR,
                SampleFlags::NONE
            ]
        );
        assert_eq!(frames[0].samples[0].1.value, None);
        assert_eq!(a.statuses()[0].status.reason(), Some(ReasonCode::Transient));
        a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        assert!(a.statuses()[0].status.is_ok());
        assert_eq!(a.statuses()[0].transient_errors, 1);
        let notes = a.take_notes();
        assert_eq!(
            notes.len(),
            1,
            "the recovery within a minute is not logged: {notes:?}"
        );
    }

    /// M4b: an absent component (the broker is stopped) gives SOURCE_ERROR samples and an Unavailable status
    /// with its reason, logged at once; the provider stays live, and its next values make it Ok again.
    #[test]
    fn an_absent_component_is_unavailable_but_the_provider_stays_live() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let frames = a.on_report(Report {
            outcome: Outcome::Absent {
                reason: ReasonCode::BrokerNotRunning,
                detail: "no broker".into(),
            },
            ..values(0, S, &[])
        });
        assert_eq!(frames[0].samples[0].1.value, None);
        assert_eq!(frames[0].samples[0].1.flags, SampleFlags::SOURCE_ERROR);
        assert!(matches!(
            a.statuses()[0].status,
            SourceStatus::Unavailable {
                reason: ReasonCode::BrokerNotRunning,
                ..
            }
        ));
        assert!(a.is_live(0), "still called");
        assert!(a.take_notes().iter().any(|n| n.contains("broker")));
        a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        assert!(a.statuses()[0].status.is_ok());
    }

    /// A report of provider `p` at second `t`: its component is absent for `reason`, with `detail`.
    fn absent(p: usize, t: i64, reason: ReasonCode, detail: &str) -> Report {
        Report {
            outcome: Outcome::Absent {
                reason,
                detail: detail.to_owned(),
            },
            ..values(p, t * S, &[])
        }
    }

    /// Item 292 review I4: a component that is absent and present in turn every second (the broker's Ryzen Master
    /// helper skipping every other record of zeros) is noted at most once a minute, each note with the count of
    /// the changes left out. Before, each change to or from Unavailable was a note: 179 in 3 minutes.
    #[test]
    fn changes_to_and_from_unavailable_are_noted_at_most_once_a_minute() {
        let mut a = assembler();
        for t in 1..=180 {
            a.on_report(values(1, t * S, &[(0, 7.0)]));
            if t % 2 == 0 {
                a.on_report(absent(0, t, ReasonCode::Transient, "every reading 0"));
            } else {
                a.on_report(values(0, t * S, &[(0, 1.0)]));
            }
        }
        let notes = a.take_notes();
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(
            notes[1..]
                .iter()
                .all(|n| n.ends_with("(59 change(s) not logged)")),
            "{notes:?}"
        );
    }

    /// Item 292 review I4: an Unavailable status whose detail changes at every report (the broker's contended
    /// status counts the samples skipped) is noted at most once a minute. Before, at every report.
    #[test]
    fn an_unavailable_detail_that_changes_at_every_report_is_noted_at_most_once_a_minute() {
        let mut a = assembler();
        for t in 1..=120 {
            a.on_report(values(1, t * S, &[(0, 7.0)]));
            let detail = format!("{t} skipped, the bus mutex held for the whole wait");
            a.on_report(absent(0, t, ReasonCode::Contended, &detail));
        }
        let notes = a.take_notes();
        assert_eq!(notes.len(), 2, "{notes:?}");
    }

    /// Item 292 review I4: after a change left out of the log, the status that holds is noted once the minute has
    /// passed, so that the log ends on it: here a component back one second after it was noted absent, then
    /// present for over a minute.
    #[test]
    fn the_status_that_holds_after_a_change_left_out_is_noted_once_the_minute_has_passed() {
        let mut a = assembler();
        a.on_report(absent(0, 1, ReasonCode::BrokerNotRunning, "no broker"));
        for t in 2..=70 {
            a.on_report(values(0, t * S, &[(0, 1.0)]));
        }
        let notes = a.take_notes();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[1], "a: ok (1 change(s) not logged)", "{notes:?}");
    }

    /// Item 292 review I4: a provider that leaves its group (here hung) is noted at once, within a minute of
    /// another note: it sends no later report that could note it.
    #[test]
    fn a_provider_that_leaves_its_group_is_noted_at_once() {
        let mut a = assembler();
        a.on_report(absent(0, 1, ReasonCode::BrokerNotRunning, "no broker"));
        a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        a.mark_unavailable(0, ReasonCode::Hung, "no answer for 30 s".into(), at(3 * S));
        let notes = a.take_notes();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[1].contains("no answer for 30 s"), "{notes:?}");
    }

    #[test]
    fn an_unavailable_provider_leaves_its_group_and_releases_pending_frames() {
        let mut a = assembler();
        a.on_report(values(0, S, &[(0, 1.0)]));
        let frames = a.on_report(Report {
            outcome: Outcome::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "gone".into(),
            },
            ..values(1, S, &[])
        });
        assert_eq!(frames.len(), 1);
        assert!(!a.is_live(1));
        assert_eq!(
            a.statuses()[1].status.reason(),
            Some(ReasonCode::NotPresent)
        );
        // Later reports of b are ignored and a alone completes the next frames.
        assert!(a.on_report(values(1, 2 * S, &[(0, 7.0)])).is_empty());
        let frames = a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        assert_eq!(frames[0].samples.len(), 1);
        assert_eq!(a.take_notes().len(), 1);
    }

    #[test]
    fn bad_entries_are_dropped_and_non_finite_values_become_implausible() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let r = Report {
            outcome: Outcome::Values(vec![
                (5, Some(1.0), SampleFlags::NONE),
                (0, Some(f64::NAN), SampleFlags::ESTIMATED),
                (0, Some(3.0), SampleFlags::NONE),
                (1, None, SampleFlags::RESET),
            ]),
            ..values(0, S, &[])
        };
        let frames = a.on_report(r);
        assert_eq!(
            frames[0].samples[..2],
            [
                (
                    SeriesId(1),
                    sample(None, SampleFlags::ESTIMATED.with(SampleFlags::IMPLAUSIBLE))
                ),
                (SeriesId(2), sample(None, SampleFlags::RESET)),
            ]
        );
        assert_eq!(a.statuses()[0].invalid_entries, 1);
    }

    /// A provider whose series are catalogued metrics: `gpu.temp` (local 0) and `cpu.busy` (local 1).
    struct Catalogued;

    impl Provider for Catalogued {
        fn source(&self) -> &str {
            "catalogued"
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            let gpu =
                perfy_model::identity::EntityKey::gpu(r"PCI\VEN_1002&DEV_7550\4&1").expect("gpu");
            vec![
                perfy_model::metrics::desc("gpu.temp", gpu, "d3dkmt").expect("catalogued"),
                perfy_model::metrics::desc(
                    "cpu.busy",
                    perfy_model::identity::EntityKey::cpu_package(0),
                    "pdh-cpu",
                )
                .expect("catalogued"),
            ]
        }
        fn cadence(&self) -> Cadence {
            Cadence::FAST_1S
        }
        fn sample(&mut self, _: &TickCtx, _: &mut FrameWriter) -> Result<(), ProviderError> {
            Ok(())
        }
    }

    /// DEC-125: values outside the metric's physical range are kept and flagged IMPLAUSIBLE, non-finite ones
    /// lose their value and are flagged IMPLAUSIBLE; plausible values and the other provider are untouched.
    #[test]
    fn implausible_values_are_kept_and_flagged_and_other_sources_are_unaffected() {
        let r = register(
            vec![Box::new(Catalogued), fake("b", 1, 1)],
            &mut MemRegistrar::default(),
        )
        .expect("register");
        let mut a = Assembler::new(&r, GRACE_US, OFF_TICK_US, Budgets::default());
        let mut frames = Vec::new();
        for (tick, temp, busy) in [
            (S, 6553.5, 0.5),
            (2 * S, f64::INFINITY, -3.0),
            (3 * S, 45.0, 1.04),
        ] {
            frames.extend(a.on_report(values(1, tick, &[(0, 7.0)])));
            frames.extend(a.on_report(Report {
                outcome: Outcome::Values(vec![
                    (0, Some(temp), SampleFlags::LATE),
                    (1, Some(busy), SampleFlags::NONE),
                ]),
                ..values(0, tick, &[])
            }));
        }
        let got: Vec<Vec<Sample>> = frames
            .iter()
            .map(|f| f.samples.iter().map(|(_, s)| *s).collect())
            .collect();
        let implausible = SampleFlags::IMPLAUSIBLE;
        assert_eq!(
            got,
            [
                vec![
                    sample(Some(6553.5), SampleFlags::LATE.with(implausible)),
                    sample(Some(0.5), SampleFlags::NONE),
                    sample(Some(7.0), SampleFlags::NONE),
                ],
                vec![
                    sample(None, SampleFlags::LATE.with(implausible)),
                    sample(Some(-3.0), implausible),
                    sample(Some(7.0), SampleFlags::NONE),
                ],
                vec![
                    sample(Some(45.0), SampleFlags::LATE),
                    sample(Some(1.04), SampleFlags::NONE),
                    sample(Some(7.0), SampleFlags::NONE),
                ],
            ]
        );
        assert!(a.statuses().iter().all(|s| s.status.is_ok()));
    }

    #[test]
    fn soft_budgets_follow_the_lane_and_period() {
        let b = Budgets::default();
        let c = |period_us, lane| Cadence { period_us, lane };
        assert_eq!(b.for_cadence(c(S, Lane::Fast)), 20_000);
        assert_eq!(b.for_cadence(c(S, Lane::Slow)), S);
        assert_eq!(b.for_cadence(c(30 * S, Lane::Slow)), 30 * S);
        assert_eq!(b.for_cadence(c(3_600 * S, Lane::Slow)), 30 * S);
    }

    #[test]
    fn groups_are_assembled_independently() {
        let mut a = assembler();
        let frames = a.on_report(Report {
            duration_us: 2_000_000,
            ..values(2, 30 * S, &[(0, 40.0)])
        });
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].group, GroupId(2));
        assert_eq!(frames[0].samples[0].0, SeriesId(4));
        assert_eq!(
            a.statuses()[2].over_budget,
            0,
            "slow lanes have a 30 s budget"
        );
        a.on_report(Report {
            duration_us: 25_000,
            ..values(0, S, &[(0, 1.0)])
        });
        assert_eq!(a.statuses()[0].over_budget, 1);
        assert_eq!(a.take_notes().len(), 1);
    }

    #[test]
    fn flush_closes_everything_pending() {
        let mut a = assembler();
        a.on_report(values(0, S, &[(0, 1.0)]));
        a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        assert_eq!(a.flush().len(), 2);
        assert!(a.flush().is_empty());
    }

    fn rows(n: u64) -> ProcessTick {
        ProcessTick {
            rows: (0..n)
                .map(|pid| perfy_model::process::ProcessRow {
                    pid,
                    create_time: 7,
                    parent_pid: 4,
                    image: std::sync::Arc::from("cargo.exe"),
                    cpu_time: Some(10),
                    working_set: 1,
                    private_bytes: 2,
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
                })
                .collect(),
            other: perfy_model::process::OtherBucket::default(),
            foreground: None,
        }
    }

    fn with_rows(report: Report, n: u64) -> Report {
        Report {
            processes: Some(rows(n)),
            ..report
        }
    }

    #[test]
    fn process_rows_travel_with_the_frame_of_their_tick() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        let frames = a.on_report(with_rows(values(0, S, &[(0, 1.0)]), 3));
        assert_eq!(frames.len(), 1);
        assert!(a.take_processes(GroupId(1), at(2 * S)).is_none());
        let section = a.take_processes(GroupId(1), at(S)).expect("a section");
        assert_eq!(
            (section.group, section.tick, section.activity),
            (GroupId(1), at(S), Activity::Unknown)
        );
        assert_eq!(section.data, rows(3));
        assert!(a.take_processes(GroupId(1), at(S)).is_none(), "taken once");
        // A provider without rows leaves its frames without a section.
        a.on_report(values(1, 2 * S, &[(0, 7.0)]));
        a.on_report(values(0, 2 * S, &[(0, 1.0)]));
        assert!(a.take_processes(GroupId(1), at(2 * S)).is_none());
        assert_eq!(a.stats().process_sections, 1);
    }

    #[test]
    fn process_rows_beyond_the_bound_are_folded_and_counted() {
        let mut a = assembler();
        a.on_report(values(1, S, &[(0, 7.0)]));
        a.on_report(with_rows(
            values(0, S, &[(0, 1.0)]),
            perfy_model::process::MAX_ROWS as u64 + 6,
        ));
        let section = a.take_processes(GroupId(1), at(S)).expect("a section");
        assert_eq!(section.data.rows.len(), perfy_model::process::MAX_ROWS);
        assert_eq!(section.data.other.processes, 6);
        assert_eq!(section.data.other.cpu_time, 60);
        assert_eq!(a.stats().truncated_process_rows, 6);
    }

    #[test]
    fn a_second_section_for_a_tick_and_late_sections_are_dropped_and_counted() {
        let mut a = assembler();
        a.on_report(with_rows(values(1, S, &[(0, 7.0)]), 1));
        a.on_report(with_rows(values(0, S, &[(0, 1.0)]), 2));
        let section = a.take_processes(GroupId(1), at(S)).expect("a section");
        assert_eq!(section.data.rows.len(), 1, "the first provider's rows win");
        // A report for a tick whose frame closed.
        a.on_report(with_rows(values(1, S, &[(0, 7.0)]), 1));
        assert_eq!(a.stats().dropped_process_sections, 2);
        // Transient errors carry no rows.
        a.on_report(Report {
            outcome: Outcome::Transient("busy".into()),
            ..with_rows(values(0, 2 * S, &[]), 1)
        });
        a.on_report(values(1, 2 * S, &[(0, 7.0)]));
        assert!(a.take_processes(GroupId(1), at(2 * S)).is_none());
        assert_eq!(a.stats().process_sections, 1);
    }
}
