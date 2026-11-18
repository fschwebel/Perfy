//! Offline recompute (docs/design/analytics.md §3.1, §11.3, §12; M6b): rebuilds the classifier input of stored
//! seconds from the store and runs the label engine over it, as the online classifier did.
//!
//! The same rules as online: the series bound are the stored series of the range (outside the `labels`
//! group), mapped by `perfy_analyze::mapper` from their stored values; process rows come in their stored form
//! (an IDLE second thinned away has none); slow-group samples enter the mapper's slow window in tick order;
//! inventory snapshots apply by the label engine's rule (the last one taken before the range, then those taken
//! within it). A recompute from the first stored second of a run gives the stored labels exactly; one that
//! starts later warms the classifier up from its own start (Explain reads at least [`WARM_UP_SECONDS`]
//! before the explained second). A CPU_ALL run under way when the range starts has its first seconds before it:
//! its reference clock comes from the stored labels (`label.clock.reference`, N3C-F01), which hold the value
//! the online classifier used.
//!
//! [`InputStream`] reads the same inputs slice by slice, the mapper carried from one slice to the next, so that
//! a long range (the relabel's replay of a day, RELABEL) never holds more than one slice of values; [`read`] is
//! one slice over the whole range.

use crate::analytics::ANALYSED_GROUP;
use perfy_analyze::ClassifierConfig;
use perfy_analyze::engine::LabelEngine;
use perfy_analyze::explain::Explanation;
use perfy_analyze::mapper::{Layout, MachineFacts, Mapper, OtherIn, ProcRowIn, ProcSecond};
#[cfg(test)]
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::signals::SecondInput;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::GroupId;
use perfy_model::identity::{EntityKey, MetricName, SeriesId, SeriesKey, SourceName};
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::reader::RawRead;
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, HashMap};

/// Seconds read before an explained second, so that smoothing, hysteresis and the 60 s windows are warm.
pub const WARM_UP_SECONDS: i64 = 300;
/// Seconds read after an explained second's look-ahead, so that the relabel's rule (`label_feed`) sees where a run
/// of unlabelled seconds after it ends: a labelled second (they were dropped) or a gap (a crash's tail). A longer
/// unlabelled run reads as a crash's tail.
pub const RUN_END_SECONDS: i64 = 120;

/// Stored values of one tick.
type Values = Vec<(SeriesId, Option<f64>)>;

/// The stored input of a range, ready to replay.
pub struct Stored {
    pub layout: Layout,
    /// Facts in effect at the start of the range.
    pub facts: MachineFacts,
    /// Snapshots taken within the range.
    pub snapshots: Vec<(Timestamp, MachineFacts)>,
    /// One input per stored second of the analysed group.
    pub inputs: Vec<SecondInput>,
    /// The classifier's configuration (the `[analytics]` app map, M8.15); the compiled defaults unless
    /// [`Stored::with_config`] sets it.
    pub cfg: ClassifierConfig,
    /// The ticks (µs) with a stored label (`label.version`), which Explain's recompute steps by the relabel's rule
    /// (`label_feed`); `None` without the series: every second is stepped.
    pub labelled: Option<std::collections::HashSet<i64>>,
}

fn ctx<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// The stored process rows of the analysed group over `[from, to)`, by tick (µs), in the form the mapper takes.
pub(crate) fn proc_seconds(
    view: &StoreView,
    from: Timestamp,
    to: Timestamp,
) -> Result<HashMap<i64, ProcSecond>, String> {
    let procs = view.read_procs(from, to).map_err(ctx("process rows"))?;
    let ids = procs
        .ticks
        .iter()
        .flat_map(|(_, t)| t.rows.iter().map(|r| r.instance));
    let known = view.instances(ids).map_err(ctx("process instances"))?;
    let mut rows: HashMap<i64, ProcSecond> = HashMap::new();
    for (g, t) in &procs.ticks {
        if *g != ANALYSED_GROUP {
            continue;
        }
        let second = ProcSecond {
            rows: t
                .rows
                .iter()
                .filter_map(|r| {
                    let i = known.get(&r.instance)?;
                    Some(ProcRowIn {
                        pid: u64::try_from(i.pid).ok()?,
                        create_time: i.create_time,
                        parent_pid: u64::try_from(i.parent_pid).unwrap_or(0),
                        image: i.image.clone(),
                        cpu_time: r.cpu_time,
                        working_set: r.working_set,
                        private_bytes: r.private_bytes,
                        io_read: r.io_read,
                        io_write: r.io_write,
                        gpu: r.gpu,
                        in_run: r.in_run,
                        run_render: r.run_render,
                    })
                })
                .collect(),
            foreground: t.foreground.and_then(|f| {
                let i = known.get(&f)?;
                Some((u64::try_from(i.pid).ok()?, i.create_time))
            }),
            other: OtherIn {
                processes: t.other.processes,
                cpu_time: t.other.cpu_time,
                private_bytes: t.other.private_bytes,
                io_bytes: t.other.io_bytes,
            },
        };
        rows.insert(t.tick.micros(), second);
    }
    Ok(rows)
}

/// The CPU_ALL reference clock stored with the labels of `[from, to)` (`label.clock.reference` of the layout's
/// package), MHz by tick (µs), and the first tick (µs) from which the series exists. Labels from that tick on that
/// have no value in the map were written without a reference; labels before it, or all labels without the series
/// (older builds), say nothing about it (N3C-F01, N3K-F01).
fn stored_references(
    view: &StoreView,
    entries: &[SeriesEntry],
    from: Timestamp,
    to: Timestamp,
) -> Result<(HashMap<i64, f64>, Option<i64>), String> {
    let mut out = HashMap::new();
    let mut since: Option<i64> = None;
    for e in entries {
        if let Some(first) = e.first_ts {
            since = Some(since.map_or(first.micros(), |s| s.min(first.micros())));
        }
        for p in view
            .read_series(e.id, from, to)
            .map_err(ctx("reference clock"))?
            .points
        {
            if let Some(mhz) = perfy_analyze::signals::clock_mhz(p.usable().map(|hz| hz / 1e6)) {
                out.insert(p.ts.micros(), mhz);
            }
        }
    }
    Ok((out, since))
}

/// The facts of a range: those in effect at its start and the snapshots taken within it.
pub struct Facts {
    pub facts: MachineFacts,
    pub snapshots: Vec<(Timestamp, MachineFacts)>,
}

/// Whether the stored reference clocks of the labels are read ([`read`], Explain) or not (the relabel, whose
/// stored labels come from an older build).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum References {
    Read,
    Ignore,
}

/// The stored inputs of a range, read slice by slice in time order ([`InputStream::next`]): the same inputs as
/// one [`read`] over the whole range, the mapper and the slow samples not fed yet carried from one slice to the
/// next.
pub struct InputStream {
    layout: Layout,
    /// The series the mapper reads: id, group and period (µs), in catalogue order.
    reads: Vec<(SeriesId, GroupId, i64)>,
    periods: HashMap<GroupId, i64>,
    mapper: Mapper,
    /// Slow-group values read but not fed yet (their tick is after the last second of the slice).
    slow: BTreeMap<(i64, u16), Values>,
    /// The start of the next slice.
    next: Timestamp,
    first: bool,
    /// The reference clock series of the layout's package, when they are read.
    references: Option<Vec<SeriesEntry>>,
    /// The stored `label.state` and `label.confidence` series of the system (RND-SR-01): a second without stored
    /// process rows whose stored label is IDLE with a confidence above 0 was thinned by the store's IDLE grid.
    idle_labels: (Option<SeriesId>, Option<SeriesId>),
    /// The stored `label.version` series of the system: a tick with a stored label.
    version_labels: Option<SeriesId>,
    /// The decoded sealed blocks kept from one slice to the next ([`InputStream::keep_blocks`], item 260); `None`:
    /// each read decodes its blocks.
    kept: Option<DecodedBlocks>,
}

impl InputStream {
    /// Prepares the stream from `from`: the layout of the series stored over `[from, layout_to)`, the facts in
    /// effect at `from` and the snapshots taken within `[from, facts_to)`.
    pub fn open(
        view: &StoreView,
        from: Timestamp,
        layout_to: Timestamp,
        facts_to: Timestamp,
        references: References,
    ) -> Result<(InputStream, Facts), String> {
        let entries = view.series().map_err(ctx("catalogue"))?;
        let periods: HashMap<GroupId, i64> = view
            .groups()
            .map_err(ctx("catalogue"))?
            .into_iter()
            .map(|g| (g.id, g.period_us))
            .collect();
        let mut keys: Vec<(SeriesId, SeriesKey)> = Vec::new();
        for e in entries.iter().filter(|e| e.group != LABEL_GROUP.id) {
            if e.last_ts.is_some_and(|l| l < from) || e.first_ts.is_some_and(|f| f >= layout_to) {
                continue;
            }
            let (Ok(metric), Ok(entity), Ok(source)) = (
                MetricName::new(&e.metric),
                EntityKey::parse(&e.entity),
                SourceName::new(&e.source),
            ) else {
                continue;
            };
            keys.push((
                e.id,
                SeriesKey {
                    metric,
                    entity,
                    source,
                },
            ));
        }
        let layout = Layout::new(keys.iter().map(|(id, k)| (*id, k)));
        let reads = entries
            .iter()
            .filter(|e| layout.reads(e.id))
            .map(|e| {
                (
                    e.id,
                    e.group,
                    periods.get(&e.group).copied().unwrap_or(1_000_000),
                )
            })
            .collect();
        let references = (references == References::Read).then(|| {
            let package = layout
                .package
                .clone()
                .unwrap_or_else(|| EntityKey::cpu_package(0));
            entries
                .iter()
                .filter(|e| {
                    e.group == LABEL_GROUP.id
                        && e.metric == perfy_analyze::record::REFERENCE_METRIC
                        && EntityKey::parse(&e.entity).is_ok_and(|k| k == package)
                })
                .cloned()
                .collect()
        });
        let label_series = |metric: &str| {
            entries
                .iter()
                .find(|e| {
                    e.group == LABEL_GROUP.id
                        && e.metric == metric
                        && EntityKey::parse(&e.entity).is_ok_and(|k| k == EntityKey::system())
                })
                .map(|e| e.id)
        };
        let idle_labels = (
            label_series("label.state"),
            label_series("label.confidence"),
        );
        let version_labels = label_series("label.version");
        let (before, within) = view
            .inventory_history(from, facts_to)
            .map_err(ctx("inventory"))?;
        let facts = Facts {
            facts: before
                .map(|s| MachineFacts::from_items(s.items()))
                .unwrap_or_default(),
            snapshots: within
                .iter()
                .map(|s| (s.taken_at, MachineFacts::from_items(s.items())))
                .collect(),
        };
        Ok((
            InputStream {
                mapper: Mapper::new(layout.clone()),
                layout,
                reads,
                periods,
                slow: BTreeMap::new(),
                next: from,
                first: true,
                references,
                idle_labels,
                version_labels,
                kept: None,
            },
            facts,
        ))
    }

    /// Keeps the decoded sealed blocks of the stream's reads from one slice to the next, at most `budget` bytes
    /// (item 260, P-F20 of the 0.2.4 audit; [`DecodedBlocks`]): a block that several slices read is decoded once
    /// while its rows do not change. The inputs are the same.
    pub fn keep_blocks(&mut self, budget: usize) {
        self.kept = Some(DecodedBlocks::new(budget));
    }

    /// The samples of `id` over `[from, to)` in `view`, through the kept blocks when the stream keeps them.
    pub fn read_series(
        &mut self,
        view: &StoreView,
        id: SeriesId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<RawRead, perfy_store::view::ViewError> {
        match &mut self.kept {
            Some(kept) => view.read_series_kept(id, from, to, kept),
            None => view.read_series(id, from, to),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The ticks (µs) of `[from, to)` with a stored label; `None` without the `label.version` series.
    pub fn labelled(
        &mut self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Option<std::collections::HashSet<i64>>, String> {
        let Some(id) = self.version_labels else {
            return Ok(None);
        };
        Ok(Some(
            self.read_series(view, id, from, to)
                .map_err(ctx("stored label versions"))?
                .points
                .iter()
                .map(|p| p.ts.micros())
                .collect(),
        ))
    }

    /// The inputs of the stored seconds of the analysed group in `[position, to)`, in tick order.
    pub fn next(&mut self, view: &StoreView, to: Timestamp) -> Result<Vec<SecondInput>, String> {
        let from = self.next;
        if to <= from {
            return Ok(Vec::new());
        }
        // Values by tick of the analysed group.
        let mut fast: BTreeMap<i64, Values> = BTreeMap::new();
        for k in 0..self.reads.len() {
            let Some(&(id, group, period)) = self.reads.get(k) else {
                break;
            };
            // Slow samples are used up to three periods after their tick.
            let start = if group == ANALYSED_GROUP || !self.first {
                from
            } else {
                Timestamp::from_micros(from.micros().saturating_sub(period.saturating_mul(3)))
            };
            let read = self
                .read_series(view, id, start, to)
                .map_err(ctx("series"))?;
            for p in read.points {
                if group == ANALYSED_GROUP {
                    let second = fast.entry(p.ts.micros()).or_default();
                    // Item 309 (DEC-223): a tick without a sample of the series (an invalid sample without a flag) is
                    // left out, as the live path leaves it out (`Online::analysed_values`): the mapper holds a
                    // written-once series' last value through it.
                    if p.value.is_some() || !p.flags.is_empty() {
                        second.push((id, p.usable()));
                    }
                } else if period > 1_000_000 {
                    self.slow
                        .entry((p.ts.micros(), group.0))
                        .or_default()
                        .push((id, p.usable()));
                }
            }
        }
        let rows = proc_seconds(view, from, to)?;
        let thinned = self.thinned_seconds(view, from, to)?;
        let (references, references_since) = match &self.references {
            Some(entries) => stored_references(view, entries, from, to)?,
            None => (HashMap::new(), None),
        };
        // Replay the mapper in tick order, the slow frames first up to each second.
        let mut inputs = Vec::with_capacity(fast.len());
        for (t, samples) in fast {
            while let Some(entry) = self.slow.first_entry()
                && entry.key().0 <= t
            {
                let ((st, g), values) = entry.remove_entry();
                let period = self.periods.get(&GroupId(g)).copied().unwrap_or(1_000_000);
                self.mapper
                    .slow(Timestamp::from_micros(st), period, &values);
            }
            let mut input = self
                .mapper
                .second(Timestamp::from_micros(t), &samples, rows.get(&t));
            input.processes_thinned = !rows.contains_key(&t) && thinned.contains(&t);
            input.cpu.stored_reference_mhz = references_since
                .filter(|since| t >= *since)
                .map(|_| references.get(&t).copied());
            inputs.push(input);
        }
        self.next = to;
        self.first = false;
        Ok(inputs)
    }

    /// The ticks (µs) of `[from, to)` off the IDLE process grid whose stored label is IDLE with a confidence above 0:
    /// the online gate judged them IDLE and the store thinned their process rows (`SecondInput::processes_thinned`,
    /// RND-SR-01). A stall second has no stored label, and one an older build stored as IDLE at confidence 0 (before
    /// LV-03) is no such second.
    fn thinned_seconds(
        &mut self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<std::collections::HashSet<i64>, String> {
        let (Some(state), Some(confidence)) = self.idle_labels else {
            return Ok(std::collections::HashSet::new());
        };
        let idle = f64::from(perfy_analyze::label::State::Idle.code());
        let off_grid = |t: i64| t.rem_euclid(perfy_analyze::pipeline::PROCESS_IDLE_GRID_US) != 0;
        let idle_ticks: std::collections::HashSet<i64> = self
            .read_series(view, state, from, to)
            .map_err(ctx("stored label states"))?
            .points
            .into_iter()
            .filter(|p| p.usable() == Some(idle) && off_grid(p.ts.micros()))
            .map(|p| p.ts.micros())
            .collect();
        if idle_ticks.is_empty() {
            return Ok(idle_ticks);
        }
        Ok(self
            .read_series(view, confidence, from, to)
            .map_err(ctx("stored label confidences"))?
            .points
            .into_iter()
            .filter(|p| p.usable().is_some_and(|c| c > 0.0) && idle_ticks.contains(&p.ts.micros()))
            .map(|p| p.ts.micros())
            .collect())
    }
}

/// Reads the stored input of `[from, to)`.
pub fn read(view: &StoreView, from: Timestamp, to: Timestamp) -> Result<Stored, String> {
    let (mut stream, facts) = InputStream::open(view, from, to, to, References::Read)?;
    let inputs = stream.next(view, to)?;
    let labelled = stream.labelled(view, from, to)?;
    Ok(Stored {
        layout: stream.layout,
        facts: facts.facts,
        snapshots: facts.snapshots,
        inputs,
        cfg: ClassifierConfig::default(),
        labelled,
    })
}

impl Stored {
    /// The same data classified with `cfg` (the configuration the collector runs with).
    pub fn with_config(mut self, cfg: ClassifierConfig) -> Stored {
        self.cfg = cfg;
        self
    }

    fn engine(&self) -> LabelEngine {
        let mut engine =
            LabelEngine::new(self.layout.clone(), self.facts.clone(), self.cfg.clone());
        for (at, f) in &self.snapshots {
            engine.snapshot(*at, f.clone());
        }
        engine
    }

    /// The labels of every second, with the engine's resource binding at each (the offline = online test).
    #[cfg(test)]
    pub fn labels(
        &self,
    ) -> Vec<(
        TickLabel,
        Vec<(perfy_analyze::score::ResourceId, EntityKey)>,
    )> {
        let mut engine = self.engine();
        let mut out = Vec::new();
        let mut settled = Vec::new();
        let mut take = |settled: &mut Vec<perfy_analyze::pipeline::Settled>,
                        engine: &LabelEngine| {
            for s in settled.drain(..) {
                out.push((s.label, engine.labels_bound().to_vec()));
            }
        };
        for i in &self.inputs {
            engine.push(i.clone(), &mut settled);
            take(&mut settled, &engine);
        }
        engine.finish(&mut settled);
        take(&mut settled, &engine);
        out
    }

    /// The Explain trace of the second `at`: the seconds before it warm the classifier up, and the two after it
    /// (when the input has them) complete its S̃, as online. The stored seconds are stepped by the relabel's rule
    /// (`label_feed`, analytics.md §11.3): a second the online queue dropped is a gap, a crash's tail is
    /// look-ahead; `at` itself is stepped whether or not it has a stored label.
    pub fn explain(&self, at: Timestamp) -> Option<Explanation> {
        if !self.inputs.iter().any(|i| i.t == at) {
            return None;
        }
        let mut engine = self.engine();
        let mut feed = crate::label_feed::LabelFeed::new();
        let mut fed = Vec::new();
        let mut warm = Vec::new();
        let mut out = Vec::new();
        for i in &self.inputs {
            let labelled = i.t == at
                || self
                    .labelled
                    .as_ref()
                    .is_none_or(|s| s.contains(&i.t.micros()));
            feed.take(i.clone(), labelled, &mut fed);
            if let Some(e) = explain_fed(&mut engine, &mut fed, at, &mut warm, &mut out) {
                return Some(e);
            }
        }
        feed.end(&mut fed);
        if let Some(e) = explain_fed(&mut engine, &mut fed, at, &mut warm, &mut out) {
            return Some(e);
        }
        engine.flush_explained(&mut out);
        out.into_iter().find(|e| e.label.t == at)
    }
}

/// Steps the seconds `fed` (a second is settled by its own push or a later one, so the pushes before `at` need no
/// trace); returns the trace of `at` once it is settled.
fn explain_fed(
    engine: &mut LabelEngine,
    fed: &mut Vec<crate::label_feed::Fed>,
    at: Timestamp,
    warm: &mut Vec<perfy_analyze::pipeline::Settled>,
    out: &mut Vec<Explanation>,
) -> Option<Explanation> {
    for f in fed.drain(..) {
        if f.input.t < at {
            engine.push(f.input, warm);
            warm.clear();
            continue;
        }
        engine.push_explained(f.input, out);
        if let Some(found) = out.iter().position(|e| e.label.t == at) {
            return Some(out.swap_remove(found));
        }
        out.clear();
    }
    None
}

#[cfg(test)]
#[path = "recompute_tests.rs"]
mod tests;
