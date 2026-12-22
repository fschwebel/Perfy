//! The label engine (M6b): the classifier with its inventory, rebuilt when the machine facts change. The
//! collector's analytics thread and the offline recompute (Explain, `query explain`, replays) drive the same
//! engine, so both apply inventory snapshots by the same rule (analytics.md §3.1):
//!
//! - a snapshot applies from the first second strictly after it was taken (`t > taken_at`);
//! - it changes something only when the inventory it gives (from the [`Layout`] and the facts) differs from the
//!   inventory in use; then the classifier restarts (its state is lost, as in a gap): the seconds the old one has
//!   waiting for their look-ahead settle first, with the samples that exist, under the old resource binding
//!   ([`LabelEngine::labels_bound`]).

use crate::explain::Explanation;
use crate::inventory::{ClassifierConfig, Inventory};
use crate::mapper::{Layout, MachineFacts};
use crate::pipeline::{Classifier, Episode, Settled};
use crate::record;
use crate::score::ResourceId;
use crate::signals::SecondInput;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use std::collections::VecDeque;

pub struct LabelEngine {
    layout: Layout,
    cfg: ClassifierConfig,
    facts: MachineFacts,
    inventory: Inventory,
    pending: VecDeque<(Timestamp, MachineFacts)>,
    classifier: Classifier,
    bound: Vec<(ResourceId, EntityKey)>,
    /// The binding of the labels the last call settled, when a change of facts replaced it in that call.
    settled_bound: Option<Vec<(ResourceId, EntityKey)>>,
    /// Episodes of classifiers replaced by a change of facts, not taken yet.
    retired: Vec<Episode>,
}

impl LabelEngine {
    pub fn new(layout: Layout, facts: MachineFacts, cfg: ClassifierConfig) -> LabelEngine {
        let inventory = layout.inventory(&facts);
        let bound = record::bind(&layout, &inventory);
        LabelEngine {
            classifier: Classifier::new(inventory.clone(), cfg.clone()),
            layout,
            cfg,
            facts,
            inventory,
            pending: VecDeque::new(),
            bound,
            settled_bound: None,
            retired: Vec::new(),
        }
    }

    /// An inventory snapshot's facts, taken at `taken_at`; applied by the first [`LabelEngine::push`] after it.
    pub fn snapshot(&mut self, taken_at: Timestamp, facts: MachineFacts) {
        self.pending.push_back((taken_at, facts));
    }

    /// Applies a new `[analytics]` configuration from the next second on (M8.15, a reload): when it differs, the
    /// classifier restarts as after a gap; the seconds it has waiting settle into `out` and its open episodes end
    /// here.
    pub fn set_config(&mut self, cfg: ClassifierConfig, out: &mut Vec<Settled>) {
        self.settled_bound = None;
        if cfg == self.cfg {
            return;
        }
        self.cfg = cfg;
        let mut old = std::mem::replace(
            &mut self.classifier,
            Classifier::new(self.inventory.clone(), self.cfg.clone()),
        );
        old.flush(out);
        self.retired.extend(old.finish());
    }

    /// The configuration in use.
    pub fn config(&self) -> &ClassifierConfig {
        &self.cfg
    }

    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The resources of the current inventory with their entities (the label series).
    pub fn bound(&self) -> &[(ResourceId, EntityKey)] {
        &self.bound
    }

    /// The resources and entities of the labels the last call settled: [`LabelEngine::bound`], or the binding a
    /// change of facts in that call replaced (the old classifier's seconds settle with it; the new one settles
    /// at most an unlabelled second in that call, which has no resource values).
    pub fn labels_bound(&self) -> &[(ResourceId, EntityKey)] {
        self.settled_bound.as_deref().unwrap_or(&self.bound)
    }

    /// Applies the snapshots due at `t`; returns the classifier they replaced, with its binding, when the
    /// inventory changed (once, however many snapshots applied: the classifiers between saw no second).
    fn apply_facts(&mut self, t: Timestamp) -> Option<Classifier> {
        let mut changed = false;
        while self.pending.front().is_some_and(|(at, _)| t > *at) {
            let Some((_, facts)) = self.pending.pop_front() else {
                break;
            };
            if facts == self.facts {
                continue;
            }
            self.facts = facts;
            let inventory = self.layout.inventory(&self.facts);
            if inventory == self.inventory {
                continue;
            }
            self.inventory = inventory;
            changed = true;
        }
        if !changed {
            return None;
        }
        let bound = record::bind(&self.layout, &self.inventory);
        self.settled_bound = Some(std::mem::replace(&mut self.bound, bound));
        Some(std::mem::replace(
            &mut self.classifier,
            Classifier::new(self.inventory.clone(), self.cfg.clone()),
        ))
    }

    /// Takes one second ([`Classifier::push`]): the labels it settles go to `out`, oldest first, with their
    /// inputs; their binding is [`LabelEngine::labels_bound`].
    pub fn push(&mut self, input: SecondInput, out: &mut Vec<Settled>) {
        self.settled_bound = None;
        if let Some(mut old) = self.apply_facts(input.t) {
            old.flush(out);
            self.retired.extend(old.finish());
        }
        self.classifier.push(input, out);
    }

    /// [`LabelEngine::push`] with the Explain trace of each second it settles.
    pub fn push_explained(&mut self, input: SecondInput, out: &mut Vec<Explanation>) {
        self.settled_bound = None;
        if let Some(mut old) = self.apply_facts(input.t) {
            old.flush_explained(out);
            self.retired.extend(old.finish());
        }
        self.classifier.push_explained(input, out);
    }

    /// Settles the seconds waiting for their look-ahead into `out`, with the samples that exist
    /// ([`Classifier::flush`]), and nothing else: the open episode runs, the smoothing and the hysteresis go on, so
    /// a next second that follows the last one continues them and one after a gap closes the runs as usual (item
    /// 544: a hold of recording). The flushed seconds keep the labels settled without their look-ahead, also when
    /// the next second follows at once. Their binding is [`LabelEngine::bound`].
    pub fn flush(&mut self, out: &mut Vec<Settled>) {
        self.settled_bound = None;
        self.classifier.flush(out);
    }

    /// Settles the seconds waiting for their look-ahead, with the samples that exist, and their traces.
    pub fn flush_explained(&mut self, out: &mut Vec<Explanation>) {
        self.settled_bound = None;
        self.classifier.flush_explained(out);
    }

    /// The oldest second waiting for its look-ahead ([`Classifier::pending`]).
    pub fn pending_since(&self) -> Option<Timestamp> {
        self.classifier.pending()
    }

    /// The starts of the episode runs still open ([`Classifier::open_starts`]).
    pub fn open_starts(&self) -> impl Iterator<Item = Timestamp> + '_ {
        self.classifier.open_starts()
    }

    /// Episodes finished so far.
    pub fn take_episodes(&mut self) -> Vec<Episode> {
        let mut out = std::mem::take(&mut self.retired);
        out.extend(self.classifier.take_episodes());
        out
    }

    /// Drops the facts of the snapshots not applied yet and returns how many there were: the end of a replay that will
    /// step no further second (item 563: the relabel frees them before it patches its block's chunks). A snapshot
    /// given after this applies as before.
    pub fn drop_snapshots(&mut self) -> usize {
        let n = self.pending.len();
        self.pending = VecDeque::new();
        n
    }

    /// The end of the input (a stop): the seconds waiting for their look-ahead settle into `out` with the samples
    /// that exist, the open runs close and the remaining episodes are returned; the engine starts again (as after a
    /// gap).
    pub fn finish(&mut self, out: &mut Vec<Settled>) -> Vec<Episode> {
        self.settled_bound = None;
        let mut old = std::mem::replace(
            &mut self.classifier,
            Classifier::new(self.inventory.clone(), self.cfg.clone()),
        );
        old.flush(out);
        let mut episodes = std::mem::take(&mut self.retired);
        episodes.extend(old.finish());
        episodes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::{DiskFact, GpuFact};
    use crate::synth;
    use perfy_model::identity::SeriesId;

    fn engine(facts: MachineFacts) -> LabelEngine {
        let keys: Vec<_> = synth::reference_series()
            .into_iter()
            .map(|d| d.key)
            .collect();
        let layout = Layout::new(
            keys.iter()
                .enumerate()
                .map(|(i, k)| (SeriesId(i as u32), k)),
        );
        LabelEngine::new(layout, facts, ClassifierConfig::default())
    }

    fn busy(t: i64) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(t));
        i.cpu.busy = Some(1.0);
        i.cpu.busy_core = Some(1.0);
        i.mem.available = Some(0.5);
        i
    }

    #[test]
    fn a_snapshot_applies_from_the_second_after_it_was_taken_and_only_when_facts_change() {
        let mut e = engine(MachineFacts::default());
        assert_eq!(
            e.bound().len(),
            13,
            "both GPUs count as discrete without facts"
        );
        let mut out = Vec::new();
        for t in 0..5 {
            e.push(busy(t), &mut out);
        }
        e.snapshot(
            Timestamp::from_micros(5_500_000),
            MachineFacts::from_items(&synth::reference_facts()),
        );
        out.clear();
        e.push(busy(5), &mut out);
        assert_eq!(
            e.bound().len(),
            13,
            "not before the second after the snapshot"
        );
        out.clear();
        e.push(busy(6), &mut out);
        assert_eq!(
            e.bound().len(),
            11,
            "the integrated GPU is no longer scored"
        );
        let settled: Vec<i64> = out.iter().map(|s| s.label.t.micros() / 1_000_000).collect();
        assert_eq!(
            settled,
            [4, 5],
            "the classifier restarted: the old one's waiting seconds settle"
        );
        assert_eq!(
            e.labels_bound().len(),
            13,
            "they keep the binding they were classified with"
        );
        e.snapshot(
            Timestamp::from_secs(7),
            MachineFacts::from_items(&synth::reference_facts()),
        );
        out.clear();
        e.push(busy(7), &mut out);
        assert!(out.is_empty(), "second 6 waits for second 8");
        for t in 8..13 {
            out.clear();
            e.push(busy(t), &mut out);
            assert_eq!(out.len(), 1, "equal facts change nothing (second {t})");
            assert_eq!(e.labels_bound().len(), 11);
        }
        assert!(out[0].label.is_on(ResourceId::CPU_ALL));
    }

    /// Item 563: the snapshots dropped are those not applied yet, and their facts never apply; a snapshot given after
    /// the drop applies as before.
    #[test]
    fn dropped_snapshots_are_those_not_applied_and_never_apply() {
        let mut e = engine(MachineFacts::default());
        let mut out = Vec::new();
        // The resources the default facts bind; the reference facts bind others.
        let default_bound = e.bound().to_vec();
        e.snapshot(
            Timestamp::from_micros(500_000),
            MachineFacts::from_items(&synth::reference_facts()),
        );
        for at in [10, 20] {
            e.snapshot(Timestamp::from_secs(at), MachineFacts::default());
        }
        e.push(busy(1), &mut out);
        let reference_bound = e.bound().to_vec();
        let dropped = e.drop_snapshots();
        for t in 2..30 {
            e.push(busy(t), &mut out);
        }
        // Still the reference facts: the default facts of the snapshots at 10 and 20 s never applied.
        let after_drop = e.bound() == reference_bound.as_slice();
        e.snapshot(Timestamp::from_secs(30), MachineFacts::default());
        e.push(busy(31), &mut out);
        assert_eq!(
            (
                dropped,
                reference_bound != default_bound,
                after_drop,
                e.bound() == default_bound.as_slice()
            ),
            (2, true, true, true),
            "the two later snapshots dropped, the one given after the drop applied"
        );
    }

    /// Item 544: a flush settles the seconds waiting for their look-ahead and nothing else, so that the input after a
    /// gap gives the labels and episodes the engine gives without the flush (the gap settles the same seconds with the
    /// same samples): a gap shorter than the merge gap (15 s) continues the episode, a longer one ends it. A next
    /// second that follows at once is the case of
    /// `a_flushed_second_keeps_its_label_when_the_next_second_follows_at_once`.
    #[test]
    fn a_flush_settles_the_waiting_seconds_and_keeps_the_runs_open() {
        let run = |gap: i64, flush: bool| {
            let mut e = engine(MachineFacts::from_items(&synth::reference_facts()));
            let mut out = Vec::new();
            for t in 0..30 {
                e.push(busy(t), &mut out);
            }
            let mut flushed = Vec::new();
            if flush {
                e.flush(&mut flushed);
            }
            let open = e.open_starts().count();
            out.extend(flushed.iter().cloned());
            for t in 30..60 {
                e.push(busy(t + gap), &mut out);
            }
            let episodes = e.finish(&mut out);
            let flushed: Vec<i64> = flushed
                .iter()
                .map(|s| s.label.t.micros() / 1_000_000)
                .collect();
            (flushed, open, out, episodes)
        };
        for gap in [5, 70] {
            let (flushed, open, labels, episodes) = run(gap, true);
            let (_, _, today_labels, today_episodes) = run(gap, false);
            assert_eq!(
                (flushed, open > 0, labels, episodes),
                (vec![28, 29], true, today_labels, today_episodes),
                "a gap of {gap} s"
            );
        }
    }

    /// Item 544: a flush settles the waiting seconds on the samples that exist, without their look-ahead; a next second
    /// that follows at once (a hold of recording released within the same second) labels each later second once and
    /// leaves the flushed labels as they are, so on input that changes they can differ from a run without the flush.
    /// Here the load drops at second 29: the flush labels it CPU_ALL on its own sample and the one before, where the
    /// look-ahead would have seen the drop.
    #[test]
    fn a_flushed_second_keeps_its_label_when_the_next_second_follows_at_once() {
        let load = |t: i64| {
            let mut i = busy(t);
            if t >= 29 {
                i.cpu.busy = Some(0.3);
                i.cpu.busy_core = Some(0.3);
            }
            i
        };
        let mut e = engine(MachineFacts::from_items(&synth::reference_facts()));
        let mut out = Vec::new();
        for t in 0..30 {
            e.push(load(t), &mut out);
        }
        let mut flushed = Vec::new();
        e.flush(&mut flushed);
        out.extend(flushed.iter().cloned());
        for t in 30..60 {
            e.push(load(t), &mut out);
        }
        let _ = e.finish(&mut out);
        let seconds: Vec<i64> = out.iter().map(|s| s.label.t.micros() / 1_000_000).collect();
        let at_29 = |labels: &[Settled]| {
            labels
                .iter()
                .find(|s| s.label.t == Timestamp::from_secs(29))
                .map(|s| s.label.is_on(ResourceId::CPU_ALL))
        };
        assert_eq!(
            (seconds, at_29(&out), at_29(&flushed)),
            ((0..60).collect::<Vec<i64>>(), Some(true), Some(true)),
            "one label per second; second 29 keeps the CPU_ALL the flush gave it"
        );
    }

    #[test]
    fn facts_equality_covers_every_fact() {
        let a = MachineFacts {
            gpus: vec![GpuFact {
                device: "1002:7550".into(),
                kind: None,
                dedicated_bytes: Some(1),
                hags: None,
            }],
            disks: vec![DiskFact {
                model: "x".into(),
                class: crate::inventory::DiskClass::Hdd,
            }],
            displays: Vec::new(),
            ccd_l3: vec![(perfy_model::identity::EntityKey::cpu_ccd(0, 0), 96 << 20)],
            cpu_vendor: None,
            cpu_name: None,
            ccd_groups: Default::default(),
        };
        let mut b = a.clone();
        assert_eq!(a, b);
        b.disks[0].class = crate::inventory::DiskClass::Nvme;
        assert_ne!(a, b);
        let mut c = a.clone();
        c.ccd_l3[0].1 = 32 << 20;
        assert_ne!(a, c, "an L3 fact changes the inventory");
        let mut d = a.clone();
        d.ccd_groups.insert(
            perfy_model::identity::EntityKey::cpu_ccd(0, 0),
            (Some(crate::inventory::GroupKind::PCores), Some(1)),
        );
        assert_ne!(a, d, "a group fact changes the inventory");
        let mut e = a.clone();
        e.displays.push(None);
        assert_ne!(a, e, "a listed display changes the inventory");
    }
}
