//! The label engine (M6b): the classifier with its inventory, rebuilt when the machine facts change. The
//! collector's analytics thread and the offline recompute (Explain, `query explain`, replays) drive the same
//! engine, so both apply inventory snapshots by the same rule (analytics.md §3.1):
//!
//! - a snapshot applies from the first second strictly after it was taken (`t > taken_at`);
//! - it changes something only when the inventory it gives (from the [`Layout`] and the facts) differs from the
//!   inventory in use; then the classifier restarts (its state is lost, as in a gap).

use crate::explain::Explanation;
use crate::inventory::{ClassifierConfig, Inventory};
use crate::mapper::{Layout, MachineFacts};
use crate::pipeline::{Classifier, Episode, TickLabel};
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
            retired: Vec::new(),
        }
    }

    /// An inventory snapshot's facts, taken at `taken_at`; applied by the first [`LabelEngine::step`] after it.
    pub fn snapshot(&mut self, taken_at: Timestamp, facts: MachineFacts) {
        self.pending.push_back((taken_at, facts));
    }

    /// Applies a new `[analytics]` configuration from the next second on (M8.15, a reload): when it differs, the
    /// classifier restarts as after a gap and its open episodes end here.
    pub fn set_config(&mut self, cfg: ClassifierConfig) {
        if cfg == self.cfg {
            return;
        }
        self.cfg = cfg;
        let old = std::mem::replace(
            &mut self.classifier,
            Classifier::new(self.inventory.clone(), self.cfg.clone()),
        );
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

    fn apply_facts(&mut self, t: Timestamp) {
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
            self.bound = record::bind(&self.layout, &self.inventory);
            let old = std::mem::replace(
                &mut self.classifier,
                Classifier::new(self.inventory.clone(), self.cfg.clone()),
            );
            self.retired.extend(old.finish());
        }
    }

    /// Classifies one second.
    pub fn step(&mut self, input: &SecondInput) -> TickLabel {
        self.apply_facts(input.t);
        self.classifier.step(input)
    }

    /// Classifies one second with its Explain trace.
    pub fn step_explained(&mut self, input: &SecondInput) -> Explanation {
        self.apply_facts(input.t);
        self.classifier.step_explained(input)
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

    /// Closes the open runs and returns the remaining episodes; the engine starts again (as after a gap).
    pub fn finish(&mut self) -> Vec<Episode> {
        let old = std::mem::replace(
            &mut self.classifier,
            Classifier::new(self.inventory.clone(), self.cfg.clone()),
        );
        let mut out = std::mem::take(&mut self.retired);
        out.extend(old.finish());
        out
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
        for t in 0..5 {
            e.step(&busy(t));
        }
        e.snapshot(
            Timestamp::from_micros(5_500_000),
            MachineFacts::from_items(&synth::reference_facts()),
        );
        e.step(&busy(5));
        assert_eq!(
            e.bound().len(),
            13,
            "not before the second after the snapshot"
        );
        let label = e.step(&busy(6));
        assert_eq!(
            e.bound().len(),
            11,
            "the integrated GPU is no longer scored"
        );
        assert!(
            !label.is_on(ResourceId::CPU_ALL),
            "the classifier restarted"
        );
        e.snapshot(
            Timestamp::from_secs(7),
            MachineFacts::from_items(&synth::reference_facts()),
        );
        for t in 7..12 {
            e.step(&busy(t));
        }
        assert!(
            e.step(&busy(12)).is_on(ResourceId::CPU_ALL),
            "equal facts change nothing"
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
            display: None,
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
    }
}
