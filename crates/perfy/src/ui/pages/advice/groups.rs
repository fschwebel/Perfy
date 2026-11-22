//! The groups of the Advice page and of `perfy report` (DEC-210, DEC-203, DEC-207; ui.md §3.7): every item of an
//! answer, from any section, goes to one group by its state, and the items to act on form one ranked list.
//!
//! - To act on: Alert, then Advised; within a state the cheapest first (cost class), then by score, unscored items
//!   (the setup checks) before scored ones of the same cost, the answer's order for ties.
//! - For information: Watching, and Ok or Insufficient evidence items that carry steps, a purchase, a ceiling or
//!   notes.
//! - Early signals (DEC-203): information, outside the count and the side-bar badge.
//! - All good: a passing check without such content, one line each.
//! - Not enough data: an Insufficient evidence item without such content, one line each.
//! - Not applicable items are not shown at all (DEC-207).
//! - Declined (DEC-208): an item to act on, for information or an early signal that the user declined, while the
//!   decline holds (`pages::advice::decline`).
//!
//! The one-line finding of a row, and of an "All good" or "Not enough data" line, is the first sentence of the item's
//! summary (D-19, item 393): it says what was found, while the cause and when evidence (DEC-206) need the summary to
//! be read and are shown in the open row. Everything here is pure, so that the page, its count and the report agree.

use crate::ui::glossary;
use perfy_wire::advice::{AdviceItem, AdviceReply, EVIDENCE_CAUSE, EVIDENCE_WHEN, ItemState};

/// Where an item comes from: the setup checks, a workload's block, or the cross-workload items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Setup,
    Workload(u8),
    Cross,
}

impl Section {
    /// The section's name on a chip and in the report: "Setup", "Gaming", "Across workloads" (T5-27: next to "All",
    /// "All workloads" read as every workload item; the section holds the cross-workload items).
    pub fn name(self) -> String {
        match self {
            Section::Setup => "Setup".to_owned(),
            Section::Workload(code) => glossary::workload_code(code),
            Section::Cross => "Across workloads".to_owned(),
        }
    }

    /// A key of the section for the page's state: "setup", "workload 2", "cross".
    pub fn key(self) -> String {
        match self {
            Section::Setup => "setup".to_owned(),
            Section::Workload(code) => format!("workload {code}"),
            Section::Cross => "cross".to_owned(),
        }
    }
}

/// The group an item is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    ToActOn,
    Information,
    EarlySignals,
    /// An item the user declined (DEC-208): set by `pages::advice::group_of` from the window's settings, never by
    /// [`group`].
    Declined,
    AllGood,
    NotEnoughData,
    /// Not applicable: not shown (DEC-207).
    Hidden,
}

/// An item of an answer with its section and its place in the answer (unique within the answer, for widget ids).
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    pub item: &'a AdviceItem,
    pub section: Section,
    pub index: usize,
}

/// Every item of `reply` with its section, in the answer's order: the setup checks, each workload's items, the
/// cross-workload items.
pub fn entries(reply: &AdviceReply) -> Vec<Entry<'_>> {
    let day0 = reply.day0.iter().map(|i| (i, Section::Setup));
    let workloads = reply.workloads.iter().flat_map(|w| {
        w.items
            .iter()
            .map(move |i| (i, Section::Workload(w.workload)))
    });
    let cross = reply.cross.iter().map(|i| (i, Section::Cross));
    day0.chain(workloads)
        .chain(cross)
        .enumerate()
        .map(|(index, (item, section))| Entry {
            item,
            section,
            index,
        })
        .collect()
}

/// Whether an item says more than its finding: steps, a purchase, a ceiling or notes.
pub fn has_content(item: &AdviceItem) -> bool {
    !item.actions.is_empty()
        || item.purchase.is_some()
        || item.ceiling.is_some()
        || !item.notes.is_empty()
}

/// The group of an item.
pub fn group(item: &AdviceItem) -> Group {
    match item.state {
        ItemState::Alert | ItemState::Advised => Group::ToActOn,
        ItemState::EarlySignal => Group::EarlySignals,
        ItemState::Watching => Group::Information,
        ItemState::Ok if has_content(item) => Group::Information,
        ItemState::Ok => Group::AllGood,
        ItemState::InsufficientEvidence if has_content(item) => Group::Information,
        ItemState::InsufficientEvidence => Group::NotEnoughData,
        ItemState::NotApplicable => Group::Hidden,
    }
}

/// The position of a state in the page's order (`glossary::ADVICE_ORDER`).
fn state_rank(state: ItemState) -> usize {
    glossary::ADVICE_ORDER
        .iter()
        .position(|s| *s == state)
        .unwrap_or(glossary::ADVICE_ORDER.len())
}

/// The cost class's place: free first, items without a cost last (as the collector ranks them).
fn cost_rank(item: &AdviceItem) -> u8 {
    item.cost.map_or(u8::MAX, |c| c as u8)
}

/// `entries` in the order of the list: by state, then cost class, then score (highest first; an item without a
/// finite score before the scored ones of its cost class), the answer's order for ties.
pub fn ranked<'a>(mut entries: Vec<Entry<'a>>) -> Vec<Entry<'a>> {
    entries.sort_by(|a, b| {
        let score = |e: &Entry<'_>| e.item.score.filter(|s| s.is_finite());
        state_rank(a.item.state)
            .cmp(&state_rank(b.item.state))
            .then(cost_rank(a.item).cmp(&cost_rank(b.item)))
            .then(match (score(a), score(b)) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some(x), Some(y)) => y.total_cmp(&x),
            })
            .then(a.index.cmp(&b.index))
    });
    entries
}

/// The value of the item's evidence line from `source`, if any.
fn evidence_of<'a>(item: &'a AdviceItem, source: &str) -> Option<&'a str> {
    item.evidence
        .iter()
        .find(|e| e.source.as_str() == source)
        .map(|e| e.value.as_str())
        .filter(|v| !v.trim().is_empty())
}

/// The item's cause (DEC-206), as received.
pub fn cause(item: &AdviceItem) -> Option<&str> {
    evidence_of(item, EVIDENCE_CAUSE)
}

/// The item's episodes (DEC-206), as received.
pub fn when(item: &AdviceItem) -> Option<&str> {
    evidence_of(item, EVIDENCE_WHEN)
}

/// Whether an evidence line is the cause or the episodes, which the row shows apart from the other evidence.
pub fn is_cause_or_when(source: &str) -> bool {
    source == EVIDENCE_CAUSE || source == EVIDENCE_WHEN
}

/// The first sentence of `text`: up to the first ". " followed by a capital letter or a digit, or the whole text.
/// A decimal point ("1.82") or an abbreviation before a lower-case word does not end it.
pub fn first_sentence(text: &str) -> &str {
    let text = text.trim();
    let mut search = 0;
    while let Some(at) = text.get(search..).and_then(|rest| rest.find(". ")) {
        let end = search + at;
        let next = text
            .get(end + 2..)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
        if next {
            return text.get(..=end).unwrap_or(text);
        }
        search = end + 2;
    }
    text
}

/// The one-line finding of a row (raw, before escaping): the first sentence of the item's summary, for every item
/// (D-19; until item 393 the cause and when lines took its place when the item carried them, DEC-210). The cause and
/// when stay in the open row ([`cause`], [`when`]).
pub fn finding(item: &AdviceItem) -> String {
    first_sentence(item.summary.as_str()).to_owned()
}

/// The count of each section's items to act on, in the sections' order (Setup, the workloads by code, Across
/// workloads); sections without one are left out.
pub fn section_counts(acting: &[Entry<'_>]) -> Vec<(Section, usize)> {
    let mut counts: std::collections::BTreeMap<Section, usize> = std::collections::BTreeMap::new();
    for e in acting {
        *counts.entry(e.section).or_default() += 1;
    }
    counts.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::advice::{EvidenceLine, ItemCost, Line};

    fn item(id: &str, state: ItemState) -> AdviceItem {
        AdviceItem {
            id: Line(id.to_owned()),
            title: Line(id.to_owned()),
            state,
            state_text: Line(String::new()),
            severity: None,
            cost: Some(ItemCost::Free),
            confidence: None,
            score: None,
            summary: Line::default(),
            evidence: Vec::new(),
            missing: Vec::new(),
            after: Vec::new(),
            actions: Vec::new(),
            purchase: None,
            ceiling: None,
            sources: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn ev(source: &str, value: &str) -> EvidenceLine {
        EvidenceLine {
            source: Line(source.to_owned()),
            value: Line(value.to_owned()),
        }
    }

    /// DEC-203, DEC-207: Alert and Advised are to act on, early signals are their own group, a passing check
    /// without content is All good, an item waiting for data without content is Not enough data, and Not applicable
    /// is hidden; content moves Ok and Insufficient evidence to information.
    #[test]
    fn each_state_goes_to_its_group() {
        let with_step = |state| AdviceItem {
            actions: vec![Line("Do this.".to_owned())],
            ..item("I", state)
        };
        assert_eq!(group(&item("A", ItemState::Alert)), Group::ToActOn);
        assert_eq!(group(&item("A", ItemState::Advised)), Group::ToActOn);
        assert_eq!(
            group(&item("E", ItemState::EarlySignal)),
            Group::EarlySignals
        );
        assert_eq!(group(&item("W", ItemState::Watching)), Group::Information);
        assert_eq!(group(&item("O", ItemState::Ok)), Group::AllGood);
        assert_eq!(group(&with_step(ItemState::Ok)), Group::Information);
        assert_eq!(
            group(&item("I", ItemState::InsufficientEvidence)),
            Group::NotEnoughData
        );
        assert_eq!(
            group(&with_step(ItemState::InsufficientEvidence)),
            Group::Information
        );
        assert_eq!(group(&item("N", ItemState::NotApplicable)), Group::Hidden);
    }

    /// The list's order: Alert before Advised whatever the section, then cost class, then score (unscored first),
    /// non-finite scores as unscored, the answer's order for ties.
    #[test]
    fn the_list_is_ranked_by_state_cost_and_score() {
        let mut list = [
            AdviceItem {
                score: Some(0.9),
                cost: Some(ItemCost::Medium),
                ..item("medium", ItemState::Advised)
            },
            AdviceItem {
                score: Some(0.1),
                ..item("free low", ItemState::Advised)
            },
            AdviceItem {
                score: Some(0.5),
                ..item("free high", ItemState::Advised)
            },
            AdviceItem {
                score: Some(f32::NAN),
                ..item("nan", ItemState::Advised)
            },
            item("setup", ItemState::Advised),
            AdviceItem {
                cost: None,
                ..item("no cost", ItemState::Advised)
            },
            item("alert", ItemState::Alert),
        ];
        list.rotate_left(1);
        let entries: Vec<Entry<'_>> = list
            .iter()
            .enumerate()
            .map(|(index, item)| Entry {
                item,
                section: Section::Cross,
                index,
            })
            .collect();
        let ids: Vec<&str> = ranked(entries).iter().map(|e| e.item.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "alert",
                "nan",
                "setup",
                "free high",
                "free low",
                "medium",
                "no cost"
            ]
        );
    }

    /// D-19: the row's finding is the summary's first sentence whether or not the item carries a cause and episodes,
    /// which [`cause`] and [`when`] still give the open row (blank values ignored).
    #[test]
    fn the_finding_is_the_first_sentence_of_the_summary() {
        let mut i = item("X", ItemState::Advised);
        i.summary = Line("Commit neared its limit. Programs can fail.".to_owned());
        assert_eq!(finding(&i), "Commit neared its limit.");
        i.evidence = vec![
            ev(EVIDENCE_CAUSE, "game.exe 71 % of the commit charge"),
            ev("telemetry mem.commit", "near 98 %"),
            ev(EVIDENCE_WHEN, "80 times on 6 days"),
        ];
        assert_eq!(finding(&i), "Commit neared its limit.");
        assert_eq!(cause(&i), Some("game.exe 71 % of the commit charge"));
        assert_eq!(when(&i), Some("80 times on 6 days"));
        i.evidence = vec![ev(EVIDENCE_CAUSE, "  ")];
        assert_eq!(cause(&i), None);
        i.summary = Line::default();
        i.evidence = vec![ev(EVIDENCE_WHEN, "80 times on 6 days")];
        assert_eq!(finding(&i), "", "no summary, no finding");
    }

    #[test]
    fn the_first_sentence_ends_at_a_full_stop_before_a_capital() {
        assert_eq!(first_sentence("One. Two."), "One.");
        assert_eq!(
            first_sentence("At most 1.82 ×, about 82 %. Then more."),
            "At most 1.82 ×, about 82 %."
        );
        assert_eq!(first_sentence("e.g. this. 3 more."), "e.g. this.");
        assert_eq!(first_sentence("No full stop"), "No full stop");
        assert_eq!(first_sentence(""), "");
        assert_eq!(first_sentence("Ends. "), "Ends.");
        assert_eq!(first_sentence("\u{e9}. \u{c9}t\u{e9}"), "\u{e9}.");
    }

    /// The chips' counts follow the sections' order: Setup, the workloads by code, Across workloads.
    #[test]
    fn sections_are_counted_in_their_order() {
        let a = item("a", ItemState::Advised);
        let e = |section, index| Entry {
            item: &a,
            section,
            index,
        };
        let list = [
            e(Section::Cross, 0),
            e(Section::Workload(3), 1),
            e(Section::Setup, 2),
            e(Section::Workload(2), 3),
            e(Section::Workload(3), 4),
        ];
        assert_eq!(
            section_counts(&list),
            [
                (Section::Setup, 1),
                (Section::Workload(2), 1),
                (Section::Workload(3), 2),
                (Section::Cross, 1)
            ]
        );
    }
}
